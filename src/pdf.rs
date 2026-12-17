//! PDF pages for the preview pane, rendered by Windows (`Windows.Data.Pdf`).
//!
//! Each open document lives in a helper process (see `host`), which keeps the
//! `PdfDocument` and renders pages on request at the width the pane needs.

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use crate::host::{self, Buf, Cur, Helper};

use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::InMemoryRandomAccessStream;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IStream};
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::core::HSTRING;

enum Msg {
    Opened(u32),
    Page(u32, u32, ColorImage),
    Failed(String),
}

pub struct Pdf {
    pub path: PathBuf,
    helper: Option<Helper>,
    rx: Receiver<Msg>,
    pub pages: Option<u32>,
    pub page: u32,
    pub error: Option<String>,
    /// (page, width) asked last, so each is rendered once.
    asked: Option<(u32, u32)>,
    tex: Option<(TextureHandle, u32, u32, [usize; 2])>,
}

impl Pdf {
    pub fn open(path: &Path, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let helper = match Helper::spawn("--nx-pdf", path, &[]) {
            Some((h, mut out)) => {
                let c = ctx.clone();
                let _ = std::thread::Builder::new().name("pdf".into()).spawn(move || {
                    let mut failed = false;
                    while let Some((tag, data)) = host::read_msg(&mut out) {
                        let mut cur = Cur(&data);
                        let msg = match tag {
                            T_OPENED => Msg::Opened(cur.u32().unwrap_or(0)),
                            T_PAGE => {
                                let (Some(p), Some(w), Some(iw), Some(ih)) = (cur.u32(), cur.u32(), cur.u32(), cur.u32()) else { break };
                                if cur.rest().len() != (iw * ih * 4) as usize {
                                    break;
                                }
                                Msg::Page(p, w, ColorImage::from_rgba_premultiplied([iw as usize, ih as usize], cur.rest()))
                            }
                            _ => {
                                failed = true;
                                Msg::Failed(String::from_utf8_lossy(&data).into_owned())
                            }
                        };
                        if tx.send(msg).is_err() {
                            return;
                        }
                        c.request_repaint();
                    }
                    // The helper is gone (crashed, or we closed it).
                    if !failed {
                        let _ = tx.send(Msg::Failed("Não foi possível abrir o PDF".into()));
                        c.request_repaint();
                    }
                });
                Some(h)
            }
            None => {
                let _ = tx.send(Msg::Failed("Não foi possível abrir o PDF".into()));
                None
            }
        };
        Self { path: path.to_path_buf(), helper, rx, pages: None, page: 0, error: None, asked: None, tex: None }
    }

    /// The current page at about `width` px (the closest rendering meanwhile).
    pub fn texture(&mut self, ctx: &egui::Context, width: u32) -> Option<(TextureId, [usize; 2])> {
        for m in self.rx.try_iter() {
            match m {
                Msg::Opened(n) => self.pages = Some(n),
                Msg::Page(p, w, img) => {
                    let size = img.resolution();
                    let tex = ctx.load_texture("pdf-page", img, TextureOptions::LINEAR);
                    self.tex = Some((tex, p, w, size));
                }
                Msg::Failed(e) => self.error = Some(e),
            }
        }
        // Widths are rounded so dragging the splitter doesn't re-render every pixel.
        let width = width.clamp(64, 1600).div_ceil(128) * 128;
        if self.pages.is_some() && self.asked != Some((self.page, width)) {
            self.asked = Some((self.page, width));
            if let Some(h) = &mut self.helper {
                h.send(&format!("{} {}", self.page, width));
            }
        }
        match &self.tex {
            Some((t, p, _, s)) if *p == self.page => Some((t.id(), *s)),
            _ => None,
        }
    }

    pub fn go(&mut self, delta: i32) {
        if let Some(n) = self.pages {
            self.page = (self.page as i64 + delta as i64).clamp(0, n.saturating_sub(1) as i64) as u32;
        }
    }
}

const T_OPENED: u8 = 1;
const T_PAGE: u8 = 2;
const T_FAILED: u8 = 3;

/// Helper process: `--nx-pdf <file>`, then "page width" lines on stdin.
pub fn host_main(args: &[String]) -> i32 {
    let Some(path) = args.first() else { return 2 };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let requests = host::requests();
    let mut out = std::io::stdout().lock();
    let doc = (|| -> windows::core::Result<PdfDocument> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_str()))?.join()?;
        PdfDocument::LoadFromFileAsync(&file)?.join()
    })();
    let doc = match doc {
        Ok(d) => d,
        Err(e) => {
            // 0x8007052B: wrong password
            let msg = if e.code().0 as u32 == 0x8007_052B { "PDF protegido por senha" } else { "Não foi possível abrir o PDF" };
            let _ = host::write_msg(&mut out, T_FAILED, msg.as_bytes());
            return 0;
        }
    };
    if host::write_msg(&mut out, T_OPENED, &Buf::default().u32(doc.PageCount().unwrap_or(0)).0).is_err() {
        return 0;
    }
    while let Ok(mut req) = requests.recv() {
        // Only the newest request matters.
        while let Ok(r) = requests.try_recv() {
            req = r;
        }
        let mut it = req.split_whitespace().map(|v| v.parse::<u32>().ok());
        let (Some(Some(page)), Some(Some(width))) = (it.next(), it.next()) else { continue };
        let sent = match render(&doc, page, width.clamp(16, 4096)) {
            Some(img) => {
                let [w, h] = img.resolution();
                let payload = Buf::default().u32(page).u32(width).u32(w as u32).u32(h as u32).bytes(img.as_raw()).0;
                host::write_msg(&mut out, T_PAGE, &payload)
            }
            None => host::write_msg(&mut out, T_FAILED, "Não foi possível exibir esta página".as_bytes()),
        };
        if sent.is_err() {
            break;
        }
    }
    0
}

pub(crate) fn first_page(path: &Path, px: u32) -> Option<ColorImage> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str())).ok()?.join().ok()?;
    let doc = PdfDocument::LoadFromFileAsync(&file).ok()?.join().ok()?;
    let size = doc.GetPage(0).ok()?.Size().ok()?;
    if !(size.Width > 0. && size.Height > 0. && size.Height / size.Width <= 2048.) { return None; }
    let width = (px as f32 * size.Width / size.Width.max(size.Height)).round().max(1.) as u32;
    render(&doc, 0, width)
}

fn render(doc: &PdfDocument, page: u32, width: u32) -> Option<ColorImage> {
    let p = doc.GetPage(page).ok()?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let opts = PdfPageRenderOptions::new().ok()?;
    opts.SetDestinationWidth(width).ok()?;
    p.RenderWithOptionsToStreamAsync(&stream, &opts).ok()?.join().ok()?;
    unsafe {
        let istream: IStream = CreateStreamOverRandomAccessStream(&stream).ok()?;
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = f.CreateDecoderFromStream(&istream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None::<&IWICPalette>, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &buf))
    }
}

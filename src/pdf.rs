//! PDF pages for the preview pane, rendered by Windows (`Windows.Data.Pdf`).
//!
//! One worker thread per open document keeps the `PdfDocument` and renders
//! pages on request at the width the pane needs.

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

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
    tx: Sender<(u32, u32)>,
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
        let (tx, req_rx) = channel::<(u32, u32)>();
        let (msg_tx, rx) = channel();
        let (p, c) = (path.to_path_buf(), ctx.clone());
        let _ = std::thread::Builder::new().name("pdf".into()).spawn(move || worker(&p, &c, req_rx, msg_tx));
        Self { path: path.to_path_buf(), tx, rx, pages: None, page: 0, error: None, asked: None, tex: None }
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
        let width = width.clamp(64, 2400).div_ceil(128) * 128;
        if self.pages.is_some() && self.asked != Some((self.page, width)) {
            self.asked = Some((self.page, width));
            let _ = self.tx.send((self.page, width));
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

fn worker(path: &Path, ctx: &egui::Context, rx: Receiver<(u32, u32)>, tx: Sender<Msg>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let doc = (|| -> windows::core::Result<PdfDocument> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()?;
        PdfDocument::LoadFromFileAsync(&file)?.join()
    })();
    let doc = match doc {
        Ok(d) => d,
        Err(e) => {
            // 0x8007052B: wrong password
            let msg = if e.code().0 as u32 == 0x8007_052B { "PDF protegido por senha" } else { "Não foi possível abrir o PDF" };
            let _ = tx.send(Msg::Failed(msg.into()));
            ctx.request_repaint();
            return;
        }
    };
    let _ = tx.send(Msg::Opened(doc.PageCount().unwrap_or(0)));
    ctx.request_repaint();
    while let Ok(mut req) = rx.recv() {
        // Only the newest request matters.
        while let Ok(r) = rx.try_recv() {
            req = r;
        }
        let (page, width) = req;
        match render(&doc, page, width) {
            Some(img) => {
                if tx.send(Msg::Page(page, width, img)).is_err() {
                    return;
                }
            }
            None => {
                let _ = tx.send(Msg::Failed("Não foi possível exibir esta página".into()));
            }
        }
        ctx.request_repaint();
    }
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

//! Asynchronous thumbnails and shell icons via `IShellItemImageFactory`.
//!
//! This uses the same thumbnail providers (and cache) as Explorer, so images,
//! videos, PDFs, fonts and app icons all work without bundling decoders.
//! Requests are served newest-first so whatever is on screen loads first.

use crate::shell::{com_init, wide};
use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HGDIOBJ,
    ReleaseDC,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapFrameDecode, IWICImagingFactory, IWICPalette,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::PCWSTR;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ThumbKind {
    /// Real content thumbnail (fails for files without one).
    Thumbnail,
    /// The shell's icon for the file.
    Icon,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Key {
    path: PathBuf,
    px: u32,
    kind: ThumbKind,
}

enum State {
    Pending,
    Ready(TextureHandle, [usize; 2]),
    Failed,
}

impl State {
    fn bytes(&self) -> usize {
        match self {
            State::Ready(_, [w, h]) => w * h * 4,
            _ => 0,
        }
    }
}

struct Queue {
    items: Mutex<VecDeque<Key>>,
    dropped: Mutex<Vec<Key>>,
    cv: Condvar,
}

const MAX_QUEUE: usize = 192;
/// Texture memory budget (RGBA bytes). Older thumbnails are evicted first.
const MAX_BYTES: usize = 48 << 20;
const WORKERS: usize = 3;

pub struct Thumbs {
    queue: Arc<Queue>,
    rx: Receiver<(Key, Option<ColorImage>)>,
    cache: HashMap<Key, (State, u64)>,
    frame: u64,
    check_budget: bool,
}

/// Size buckets keep the number of distinct textures low.
const BUCKETS: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];

pub fn bucket(px: f32) -> u32 {
    BUCKETS.into_iter().find(|&b| b as f32 >= px).unwrap_or(2048)
}

impl Thumbs {
    pub fn new(ctx: egui::Context) -> Self {
        let queue = Arc::new(Queue { items: Mutex::new(VecDeque::new()), dropped: Mutex::new(Vec::new()), cv: Condvar::new() });
        let (tx, rx) = sync_channel(4);
        for i in 0..WORKERS {
            let (q, tx, ctx): (Arc<Queue>, SyncSender<_>, egui::Context) = (queue.clone(), tx.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("thumbs-{i}"))
                .spawn(move || {
                    com_init();
                    loop {
                        let key = {
                            let mut items = q.items.lock().unwrap();
                            loop {
                                if let Some(k) = items.pop_back() {
                                    break k;
                                }
                                items = q.cv.wait(items).unwrap();
                            }
                        };
                        let img = match key.kind {
                            ThumbKind::Thumbnail if crate::artwork::handles(&key.path) => {
                                crate::artwork::thumbnail(&key.path, key.px)
                                    .or_else(|| shell_image(&key.path, key.px, key.kind))
                            }
                            // The shell's thumbnail cache drops alpha at small
                            // sizes; decode alpha-capable formats directly.
                            ThumbKind::Thumbnail if wic_preferred(&key.path) => {
                                wic_image(&key.path, key.px).or_else(|| shell_image(&key.path, key.px, key.kind))
                            }
                            _ => shell_image(&key.path, key.px, key.kind),
                        };
                        if tx.send((key, img)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawn thumbnail worker");
        }
        Self { queue, rx, cache: HashMap::new(), frame: 0, check_budget: false }
    }

    /// Upload finished images and evict old textures. Call once per frame.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for k in self.queue.dropped.lock().unwrap().drain(..) {
            self.cache.remove(&k);
        }
        let mut uploaded = 0;
        while uploaded < 24 {
            let Ok((key, img)) = self.rx.try_recv() else { break };
            let state = match img {
                Some(img) => {
                    let size = img.resolution();
                    let tex = ctx.load_texture(format!("thumb:{}:{}", key.path.display(), key.px), img, TextureOptions::LINEAR);
                    uploaded += 1;
                    State::Ready(tex, size)
                }
                None => State::Failed,
            };
            let lu = self.cache.get(&key).map(|e| e.1).unwrap_or(self.frame);
            self.cache.insert(key, (state, lu));
        }
        if uploaded == 24 {
            ctx.request_repaint();
        }
        // Only successful uploads can increase texture memory.
        if uploaded == 0 && !self.check_budget && self.cache.len() <= 4000 {
            return;
        }
        self.check_budget = false;
        let bytes: usize = self.cache.values().map(|(s, _)| s.bytes()).sum();
        if bytes > MAX_BYTES || self.cache.len() > 4000 {
            // Evict least recently used down to 3/4 of the budget.
            let mut ages: Vec<(u64, usize, Key)> = self
                .cache
                .iter()
                .filter(|(_, (s, _))| !matches!(s, State::Pending))
                .map(|(k, (s, lu))| (*lu, s.bytes(), k.clone()))
                .collect();
            ages.sort_by_key(|a| a.0);
            let (mut left, mut n) = (bytes, self.cache.len());
            for (lu, b, k) in ages {
                if (left <= MAX_BYTES * 3 / 4 && n <= 3000) || lu == self.frame {
                    break;
                }
                self.cache.remove(&k);
                left -= b;
                n -= 1;
            }
            self.check_budget = left > MAX_BYTES;
        }
    }

    /// Returns the texture if ready; otherwise queues it and returns None.
    pub fn get(&mut self, path: &Path, px: u32, kind: ThumbKind) -> Option<(TextureId, egui::Vec2)> {
        let key = Key { path: path.to_path_buf(), px, kind };
        if let Some((state, lu)) = self.cache.get_mut(&key) {
            *lu = self.frame;
            return match state {
                State::Ready(t, [w, h]) => Some((t.id(), egui::vec2(*w as f32, *h as f32))),
                _ => None,
            };
        }
        self.cache.insert(key.clone(), (State::Pending, self.frame));
        let mut items = self.queue.items.lock().unwrap();
        items.push_back(key);
        if items.len() > MAX_QUEUE {
            if let Some(old) = items.pop_front() {
                self.queue.dropped.lock().unwrap().push(old);
            }
        }
        drop(items);
        self.queue.cv.notify_one();
        None
    }

    /// Like `get`, but while that size loads, shows the closest one already
    /// made (no spinner flash when a preview grows).
    pub fn get_or_nearest(&mut self, path: &Path, px: u32, kind: ThumbKind) -> Option<(TextureId, egui::Vec2)> {
        if let Some(t) = self.get(path, px, kind) {
            return Some(t);
        }
        let frame = self.frame;
        BUCKETS.iter().rev().filter(|&&b| b != px).find_map(|&b| {
            let key = Key { path: path.to_path_buf(), px: b, kind };
            match self.cache.get_mut(&key) {
                Some((State::Ready(t, [w, h]), lu)) => {
                    *lu = frame;
                    Some((t.id(), egui::vec2(*w as f32, *h as f32)))
                }
                _ => None,
            }
        })
    }

    pub fn is_failed(&self, path: &Path, px: u32, kind: ThumbKind) -> bool {
        let key = Key { path: path.to_path_buf(), px, kind };
        matches!(self.cache.get(&key), Some((State::Failed, _)))
    }

    /// Release every texture (e.g. while the window is minimized).
    pub fn trim(&mut self) {
        self.cache.retain(|_, (s, _)| matches!(s, State::Pending));
    }

    /// Drop queued work (e.g. after navigating away).
    pub fn clear_queue(&mut self) {
        let mut items = self.queue.items.lock().unwrap();
        for k in items.drain(..) {
            self.cache.remove(&k);
        }
    }

    /// Forget everything for a path (after it changed on disk).
    pub fn invalidate(&mut self, path: &Path) {
        self.cache.retain(|k, _| k.path != path);
    }
}

fn wic_preferred(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "gif" | "ico" | "webp" | "tif" | "tiff" | "cur")
}

thread_local! {
    static WIC: Option<IWICImagingFactory> =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };
}

/// Decode with WIC, scaled to fit `px`, keeping straight alpha. For
/// multi-frame containers (ICO) the largest frame is used.
pub(crate) fn wic_image(path: &Path, px: u32) -> Option<ColorImage> {
    WIC.with(|f| {
        let f = f.as_ref()?;
        unsafe {
            let w = wide(path);
            let dec = f.CreateDecoderFromFilename(PCWSTR(w.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
            let n = dec.GetFrameCount().ok()?.clamp(1, 64);
            let mut best: Option<(IWICBitmapFrameDecode, u32, u32)> = None;
            let is_multi_size = matches!(
                path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                Some("ico" | "cur")
            );
            for i in 0..if is_multi_size { n } else { 1 } {
                let Ok(fr) = dec.GetFrame(i) else { continue };
                let (mut fw, mut fh) = (0u32, 0u32);
                if fr.GetSize(&mut fw, &mut fh).is_err() {
                    continue;
                }
                if best.as_ref().is_none_or(|b| fw as u64 * fh as u64 > b.1 as u64 * b.2 as u64) {
                    best = Some((fr, fw, fh));
                }
            }
            let (frame, sw, sh) = best?;
            if sw == 0 || sh == 0 {
                return None;
            }
            let scale = (px as f32 / sw.max(sh) as f32).min(1.0);
            let (dw, dh) = (((sw as f32 * scale).round() as u32).max(1), ((sh as f32 * scale).round() as u32).max(1));
            let scaler = f.CreateBitmapScaler().ok()?;
            scaler.Initialize(&frame, dw, dh, WICBitmapInterpolationModeFant).ok()?;
            let conv = f.CreateFormatConverter().ok()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None::<&IWICPalette>, 0.0, WICBitmapPaletteTypeCustom)
                .ok()?;
            let mut buf = vec![0u8; (dw * dh * 4) as usize];
            conv.CopyPixels(std::ptr::null(), dw * 4, &mut buf).ok()?;
            Some(ColorImage::from_rgba_unmultiplied([dw as usize, dh as usize], &buf))
        }
    })
}

fn shell_image(path: &Path, px: u32, kind: ThumbKind) -> Option<ColorImage> {
    unsafe {
        let w = wide(path);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags = match kind {
            ThumbKind::Thumbnail => SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
            ThumbKind::Icon => SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        };
        let hbmp = factory.GetImage(SIZE { cx: px as i32, cy: px as i32 }, flags).ok()?;
        let obj = HGDIOBJ(hbmp.0);
        let mut bm = BITMAP::default();
        let got = GetObjectW(obj, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if got == 0 || w <= 0 || h <= 0 {
            let _ = DeleteObject(obj);
            return None;
        }
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let hdc = GetDC(None);
        let lines = GetDIBits(hdc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, hdc);
        let _ = DeleteObject(obj);
        if lines == 0 {
            return None;
        }
        let has_alpha = bm.bmBitsPixel == 32 && buf.chunks_exact(4).any(|p| p[3] != 0);
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2); // BGRA -> RGBA
            if !has_alpha {
                p[3] = 255;
            }
        }
        // Shell bitmaps are usually premultiplied, but some thumbnail
        // providers (e.g. PNG with transparency) hand back straight alpha.
        // A colour channel above its alpha can't be premultiplied, so use
        // that as the tell.
        let straight = has_alpha && buf.chunks_exact(4).any(|p| p[0].max(p[1]).max(p[2]) > p[3]);
        let size = [w as usize, h as usize];
        Some(if straight { ColorImage::from_rgba_unmultiplied(size, &buf) } else { ColorImage::from_rgba_premultiplied(size, &buf) })
    }
}

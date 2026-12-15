//! Playback in the preview pane.
//!
//! Videos and audio go through the Media Foundation *Media Engine* (the same
//! engine behind the Windows media apps), so every codec the system has works
//! and audio output comes for free. It runs in frame-server mode inside a
//! helper process (see `host`), decoding on the GPU when it can: frames are
//! scaled to what the pane shows and sent to the UI as RGBA. GIFs are decoded
//! and composited with WIC in-process.

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::host::{self, Buf, Cur, Helper};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppRGBA, IWICBitmapSource,
    IWICImagingFactory, IWICMetadataQueryReader, IWICPalette, WICBitmapCacheOnLoad, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapLockRead, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad, WICRect,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFMediaEngine, IMFMediaEngineClassFactory, IMFMediaEngineNotify,
    IMFDXGIDeviceManager, IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MFCreateDXGIDeviceManager, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION, MFARGB,
    MFCreateAttributes, MFSTARTUP_FULL, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::{VT_UI1, VT_UI2, VT_UI4};
use windows::core::{BSTR, Interface, PCWSTR, implement};

/// Formats the Media Engine plays here.
pub fn is_playable(ext: &str) -> bool {
    matches!(
        ext,
        "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" | "3gp" | "mpg" | "mpeg" | "ts" | "m2ts"
            | "mp3" | "wav" | "m4a" | "aac" | "flac" | "wma" | "ogg" | "opus" | "aiff" | "aif" | "amr"
    )
}

pub fn is_gif(ext: &str) -> bool {
    ext == "gif"
}

/// "1:05" / "1:02:03".
pub fn clock(secs: f64) -> String {
    let s = if secs.is_finite() { secs.max(0.0) as u64 } else { 0 };
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ---------------------------------------------------------------------------
// Media Engine player

#[derive(Clone, Default, Debug)]
pub struct Status {
    /// Metadata loaded (duration / size known).
    pub ready: bool,
    pub duration: f64,
    pub position: f64,
    pub paused: bool,
    pub muted: bool,
    pub ended: bool,
    pub has_video: bool,
    pub size: [u32; 2],
    pub error: Option<String>,
}

enum Cmd {
    Play,
    Pause,
    Mute(bool),
    Volume(f64),
    Seek(f64),
    MaxPx(u32),
}

impl Cmd {
    fn line(&self) -> String {
        match self {
            Cmd::Play => "play".into(),
            Cmd::Pause => "pause".into(),
            Cmd::Mute(m) => format!("mute {}", *m as u8),
            Cmd::Volume(v) => format!("vol {v}"),
            Cmd::Seek(t) => format!("seek {t}"),
            Cmd::MaxPx(p) => format!("max {p}"),
        }
    }

    fn parse(line: &str) -> Option<Cmd> {
        let (verb, arg) = line.split_once(' ').unwrap_or((line, ""));
        Some(match verb {
            "play" => Cmd::Play,
            "pause" => Cmd::Pause,
            "mute" => Cmd::Mute(arg == "1"),
            "vol" => Cmd::Volume(arg.parse().ok()?),
            "seek" => Cmd::Seek(arg.parse().ok()?),
            "max" => Cmd::MaxPx(arg.parse().ok()?),
            _ => return None,
        })
    }
}

struct Shared {
    status: Mutex<Status>,
    frame: Mutex<Option<ColorImage>>,
    quit: AtomicBool,
    /// Largest side, in pixels, frames are scaled to.
    max_px: AtomicU32,
}

pub struct Player {
    pub path: PathBuf,
    shared: Arc<Shared>,
    helper: Option<Helper>,
    /// In-process engine (tests).
    #[cfg(test)]
    local: Option<Sender<Cmd>>,
    tex: Option<(TextureHandle, [usize; 2])>,
    /// Position shown while a seek is in flight (no jumping back).
    seek_to: Option<(f64, Instant)>,
}

#[implement(IMFMediaEngineNotify)]
struct Notify {
    ctx: egui::Context,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, _event: u32, _p1: usize, _p2: u32) -> windows::core::Result<()> {
        self.ctx.request_repaint();
        Ok(())
    }
}

impl Player {
    pub fn new(path: &Path, ctx: &egui::Context, muted: bool, volume: f32, max_px: u32) -> Self {
        let shared = Self::shared(muted, max_px);
        let extra = [(muted as u8).to_string(), volume.clamp(0.0, 1.0).to_string(), max_px.max(64).to_string()];
        let helper = match Helper::spawn("--nx-media", path, &extra) {
            Some((h, mut out)) => {
                let (s, c) = (shared.clone(), ctx.clone());
                let _ = std::thread::Builder::new().name("media".into()).spawn(move || {
                    while let Some((tag, data)) = host::read_msg(&mut out) {
                        match tag {
                            T_STATUS => {
                                if let Some(st) = decode_status(&data) {
                                    *s.status.lock().unwrap() = st;
                                }
                            }
                            T_FRAME => {
                                let mut cur = Cur(&data);
                                let (Some(w), Some(h)) = (cur.u32(), cur.u32()) else { break };
                                if cur.rest().len() == (w * h * 4) as usize {
                                    *s.frame.lock().unwrap() = Some(ColorImage::from_rgba_premultiplied([w as usize, h as usize], cur.rest()));
                                }
                            }
                            _ => {}
                        }
                        c.request_repaint();
                    }
                    // The helper ended without saying why: it crashed (a codec, usually).
                    if !s.quit.load(Ordering::Relaxed) {
                        let mut st = s.status.lock().unwrap();
                        if st.error.is_none() {
                            st.error = Some("Não foi possível reproduzir este arquivo".into());
                        }
                        c.request_repaint();
                    }
                });
                Some(h)
            }
            None => {
                shared.status.lock().unwrap().error = Some("Não foi possível reproduzir este arquivo".into());
                None
            }
        };
        Self {
            path: path.to_path_buf(),
            shared,
            helper,
            #[cfg(test)]
            local: None,
            tex: None,
            seek_to: None,
        }
    }

    fn shared(muted: bool, max_px: u32) -> Arc<Shared> {
        Arc::new(Shared {
            status: Mutex::new(Status { paused: false, muted, ..Default::default() }),
            frame: Mutex::new(None),
            quit: AtomicBool::new(false),
            max_px: AtomicU32::new(max_px.max(64)),
        })
    }

    /// The engine on a thread of this process (tests can't spawn the helper).
    #[cfg(test)]
    fn new_local(path: &Path, ctx: &egui::Context, muted: bool, max_px: u32) -> Self {
        let shared = Self::shared(muted, max_px);
        let (tx, rx) = channel();
        let (p, s, c) = (path.to_path_buf(), shared.clone(), ctx.clone());
        let _ = std::thread::spawn(move || {
            if let Err(e) = run(&p, &s, &c, rx, muted, 1.0) {
                s.status.lock().unwrap().error = Some(if e.is_empty() { "erro".into() } else { e });
            }
        });
        Self { path: path.to_path_buf(), shared, helper: None, local: Some(tx), tex: None, seek_to: None }
    }

    fn send(&mut self, cmd: Cmd) {
        #[cfg(test)]
        if let Some(tx) = &self.local {
            let _ = tx.send(cmd);
            return;
        }
        if let Some(h) = &mut self.helper {
            h.send(&cmd.line());
        }
    }

    pub fn status(&self) -> Status {
        let mut st = self.shared.status.lock().unwrap().clone();
        if let Some((t, at)) = self.seek_to {
            if at.elapsed() < Duration::from_millis(600) {
                st.position = t;
            }
        }
        st
    }

    pub fn set_max_px(&mut self, px: u32) {
        let px = px.max(64);
        if self.shared.max_px.swap(px, Ordering::Relaxed) != px {
            self.send(Cmd::MaxPx(px));
        }
    }

    /// The latest frame (uploaded when a new one arrived).
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<(TextureId, [usize; 2])> {
        if let Some(img) = self.shared.frame.lock().unwrap().take() {
            let size = img.resolution();
            match &mut self.tex {
                Some((t, s)) => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = size;
                }
                None => self.tex = Some((ctx.load_texture("media-frame", img, TextureOptions::LINEAR), size)),
            }
        }
        self.tex.as_ref().map(|(t, s)| (t.id(), *s))
    }

    pub fn play(&mut self) {
        self.send(Cmd::Play);
        let mut st = self.shared.status.lock().unwrap();
        st.paused = false;
        st.ended = false;
    }

    pub fn pause(&mut self) {
        self.send(Cmd::Pause);
        self.shared.status.lock().unwrap().paused = true;
    }

    pub fn toggle(&mut self) {
        let st = self.status();
        if st.paused || st.ended { self.play() } else { self.pause() }
    }

    pub fn set_muted(&mut self, m: bool) {
        self.send(Cmd::Mute(m));
        self.shared.status.lock().unwrap().muted = m;
    }

    /// 0.0 ..= 1.0
    pub fn set_volume(&mut self, v: f32) {
        self.send(Cmd::Volume(v.clamp(0.0, 1.0) as f64));
    }

    pub fn seek(&mut self, secs: f64) {
        self.send(Cmd::Seek(secs));
        self.seek_to = Some((secs, Instant::now()));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Relaxed);
    }
}

const T_STATUS: u8 = 1;
const T_FRAME: u8 = 2;

fn encode_status(st: &Status) -> Vec<u8> {
    let flags = st.ready as u32 | (st.paused as u32) << 1 | (st.muted as u32) << 2 | (st.ended as u32) << 3 | (st.has_video as u32) << 4;
    let b = Buf::default().u32(flags).f64(st.duration).f64(st.position).u32(st.size[0]).u32(st.size[1]);
    b.bytes(st.error.as_deref().unwrap_or("").as_bytes()).0
}

fn decode_status(data: &[u8]) -> Option<Status> {
    let mut c = Cur(data);
    let flags = c.u32()?;
    let (duration, position, w, h) = (c.f64()?, c.f64()?, c.u32()?, c.u32()?);
    let err = String::from_utf8_lossy(c.rest()).into_owned();
    Some(Status {
        ready: flags & 1 != 0,
        paused: flags & 2 != 0,
        muted: flags & 4 != 0,
        ended: flags & 8 != 0,
        has_video: flags & 16 != 0,
        duration,
        position,
        size: [w, h],
        error: (!err.is_empty()).then_some(err),
    })
}

/// Helper process: `--nx-media <file> <muted 0|1> <volume> <max_px>`, then
/// commands on stdin; status and frames go to stdout.
pub fn host_main(args: &[String]) -> i32 {
    let Some(path) = args.first().map(PathBuf::from) else { return 2 };
    let muted = args.get(1).is_some_and(|m| m == "1");
    let volume: f32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let max_px: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(640);
    let shared = Player::shared(muted, max_px);
    let (tx, rx) = channel();
    let lines = host::requests();
    std::thread::spawn(move || {
        for l in lines {
            if let Some(c) = Cmd::parse(&l) {
                if tx.send(c).is_err() {
                    break;
                }
            }
        }
    });
    let done = Arc::new(AtomicBool::new(false));
    {
        let (s, d) = (shared.clone(), done.clone());
        std::thread::spawn(move || {
            // No UI in this process: repaint requests go nowhere.
            let ctx = egui::Context::default();
            if let Err(e) = run(&path, &s, &ctx, rx, muted, volume) {
                let msg = if e.is_empty() { "Não foi possível reproduzir este arquivo".to_string() } else { e };
                s.status.lock().unwrap().error = Some(msg);
            }
            d.store(true, Ordering::Relaxed);
        });
    }
    let mut out = std::io::stdout().lock();
    let mut last = Vec::new();
    let mut last_at = Instant::now();
    loop {
        let finished = done.load(Ordering::Relaxed);
        // Only the newest frame is sent: a slow reader just skips frames.
        let frame = shared.frame.lock().unwrap().take();
        if let Some(img) = frame {
            let [w, h] = img.resolution();
            let payload = Buf::default().u32(w as u32).u32(h as u32).bytes(img.as_raw()).0;
            if host::write_msg(&mut out, T_FRAME, &payload).is_err() {
                return 0;
            }
        }
        let st = encode_status(&shared.status.lock().unwrap());
        if st != last || last_at.elapsed() > Duration::from_millis(500) {
            if host::write_msg(&mut out, T_STATUS, &st).is_err() {
                return 0;
            }
            last = st;
            last_at = Instant::now();
        }
        if finished {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn hr(e: windows::core::Error) -> String {
    let _ = e;
    String::new()
}

fn run(path: &Path, shared: &Shared, ctx: &egui::Context, rx: Receiver<Cmd>, muted: bool, volume: f32) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(hr)?;
        let soft = std::env::var_os("NX_SOFTWARE_VIDEO").is_some();
        let mut r = play_loop(path, shared, ctx, &rx, muted, volume, !soft);
        // Some drivers refuse hardware decoding: try again in software.
        if r.is_err() && !soft && !shared.status.lock().unwrap().ready && !shared.quit.load(Ordering::Relaxed) {
            r = play_loop(path, shared, ctx, &rx, muted, volume, false);
        } else if r.as_ref().is_err_and(|e| e == GPU_FAILED) {
            r = play_loop(path, shared, ctx, &rx, muted, volume, false);
        }
        let _ = MFShutdown();
        r
    }
}

/// Hardware decoding plays but no frame can be read back.
const GPU_FAILED: &str = "gpu";

unsafe fn play_loop(
    path: &Path,
    shared: &Shared,
    ctx: &egui::Context,
    rx: &Receiver<Cmd>,
    muted: bool,
    volume: f32,
    use_gpu: bool,
) -> Result<(), String> {
    unsafe {
        let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_ALL).map_err(hr)?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(hr)?;
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2).map_err(hr)?;
        let attrs = attrs.ok_or_else(String::new)?;
        let notify: IMFMediaEngineNotify = Notify { ctx: ctx.clone() }.into();
        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify).map_err(hr)?;
        // DXGI_FORMAT_B8G8R8A8_UNORM
        attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, 87).map_err(hr)?;
        // Hardware decoding keeps the decoder's frame pool in video memory
        // (software decoding of a 1080p stream costs ~150 MB of RAM).
        let gpu = if use_gpu { Gpu::new() } else { None };
        let (mut gpu_frames, mut gpu_misses) = (0u32, 0u32);
        if let Some(g) = &gpu {
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &g.manager).map_err(hr)?;
        }
        let engine: IMFMediaEngine = factory.CreateInstance(0, &attrs).map_err(hr)?;
        let _ = engine.SetMuted(muted);
        let _ = engine.SetVolume(volume.clamp(0.0, 1.0) as f64);
        engine.SetSource(&BSTR::from(path.to_string_lossy().as_ref())).map_err(hr)?;
        let _ = engine.Play();

        let mut last_pts = i64::MIN;
        let mut bitmap: Option<(windows::Win32::Graphics::Imaging::IWICBitmap, u32, u32)> = None;
        let mut last_status = Instant::now() - Duration::from_secs(1);
        while !shared.quit.load(Ordering::Relaxed) {
            for cmd in rx.try_iter() {
                let _ = match cmd {
                    Cmd::Play => {
                        if engine.IsEnded().as_bool() {
                            let _ = engine.SetCurrentTime(0.0);
                        }
                        engine.Play()
                    }
                    Cmd::Pause => engine.Pause(),
                    Cmd::Mute(m) => engine.SetMuted(m),
                    Cmd::Volume(v) => engine.SetVolume(v),
                    Cmd::Seek(t) => engine.SetCurrentTime(t),
                    Cmd::MaxPx(p) => {
                        shared.max_px.store(p.max(64), Ordering::Relaxed);
                        Ok(())
                    }
                };
            }
            if let Ok(err) = engine.GetError() {
                let code = err.GetErrorCode();
                if code != 0 {
                    return Err(match code {
                        // MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED
                        4 => "Formato não suportado pelos codecs instalados".into(),
                        // MF_MEDIA_ENGINE_ERR_DECODE
                        3 => "Não foi possível decodificar este arquivo".into(),
                        _ => String::new(),
                    });
                }
            }
            let ready = engine.GetReadyState() >= 1;
            let has_video = ready && engine.HasVideo().as_bool();
            let mut new_frame = false;
            if has_video {
                if let Ok(pts) = engine.OnVideoStreamTick() {
                    if pts != last_pts {
                        last_pts = pts;
                        let (mut vw, mut vh) = (0u32, 0u32);
                        let _ = engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh));
                        if vw > 0 && vh > 0 {
                            let max = shared.max_px.load(Ordering::Relaxed) as f32;
                            let scale = (max / vw.max(vh) as f32).min(1.0);
                            let (w, h) = (((vw as f32 * scale) as u32).max(2), ((vh as f32 * scale) as u32).max(2));
                            let dst = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
                            let black = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
                            if let Some(g) = &gpu {
                                if let Some(img) = g.transfer(&engine, w, h, &dst, &black) {
                                    *shared.frame.lock().unwrap() = Some(img);
                                    new_frame = true;
                                    gpu_frames += 1;
                                } else {
                                    gpu_misses += 1;
                                    if gpu_frames == 0 && gpu_misses >= 20 {
                                        let _ = engine.Shutdown();
                                        return Err(GPU_FAILED.into());
                                    }
                                }
                            } else {
                                if bitmap.as_ref().is_none_or(|b| b.1 != w || b.2 != h) {
                                    bitmap = wic
                                        .CreateBitmap(w, h, &GUID_WICPixelFormat32bppBGRA, WICBitmapCacheOnLoad)
                                        .ok()
                                        .map(|b| (b, w, h));
                                }
                                if let Some((bmp, _, _)) = &bitmap {
                                    if engine.TransferVideoFrame(bmp, None, &dst, Some(&black)).is_ok() {
                                        if let Some(img) = read_bgra(bmp, w, h) {
                                            *shared.frame.lock().unwrap() = Some(img);
                                            new_frame = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if new_frame || last_status.elapsed() > Duration::from_millis(200) {
                last_status = Instant::now();
                let mut st = shared.status.lock().unwrap();
                st.ready = ready;
                st.has_video = has_video;
                let d = engine.GetDuration();
                st.duration = if d.is_finite() { d } else { 0.0 };
                st.position = engine.GetCurrentTime();
                st.paused = engine.IsPaused().as_bool();
                st.ended = engine.IsEnded().as_bool();
                st.muted = engine.GetMuted().as_bool();
                if has_video {
                    let (mut vw, mut vh) = (0u32, 0u32);
                    let _ = engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh));
                    st.size = [vw, vh];
                }
                drop(st);
                ctx.request_repaint();
            }
            std::thread::sleep(Duration::from_millis(if has_video { 5 } else { 30 }));
        }
        let _ = engine.Shutdown();
        Ok(())
    }
}

/// D3D11 device shared with the Media Engine for hardware decoding, plus the
/// textures frames are scaled into and read back from.
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    targets: std::cell::RefCell<Option<(ID3D11Texture2D, ID3D11Texture2D, u32, u32)>>,
}

impl Gpu {
    fn new() -> Option<Self> {
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .ok()?;
            let (device, context) = (device?, context?);
            let mt: ID3D11Multithread = context.cast().ok()?;
            let _ = mt.SetMultithreadProtected(true);
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
            let manager = manager?;
            manager.ResetDevice(&device, token).ok()?;
            Some(Self { device, context, manager, targets: Default::default() })
        }
    }

    fn transfer(&self, engine: &IMFMediaEngine, w: u32, h: u32, dst: &RECT, border: &MFARGB) -> Option<ColorImage> {
        unsafe {
            let mut targets = self.targets.borrow_mut();
            if targets.as_ref().is_none_or(|t| t.2 != w || t.3 != h) {
                let mut desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut tex = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                let mut staging = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut staging)).ok()?;
                *targets = Some((tex?, staging?, w, h));
            }
            let (tex, staging, _, _) = targets.as_ref()?;
            engine.TransferVideoFrame(tex, None, dst, Some(border)).ok()?;
            self.context.CopyResource(staging, tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).ok()?;
            let pitch = map.RowPitch as usize;
            let data = std::slice::from_raw_parts(map.pData as *const u8, pitch * h as usize);
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h as usize {
                let row = &data[y * pitch..y * pitch + w as usize * 4];
                pixels.extend(row.chunks_exact(4).map(|px| egui::Color32::from_rgb(px[2], px[1], px[0])));
            }
            self.context.Unmap(staging, 0);
            Some(ColorImage::new([w as usize, h as usize], pixels))
        }
    }
}

unsafe fn read_bgra(bmp: &windows::Win32::Graphics::Imaging::IWICBitmap, w: u32, h: u32) -> Option<ColorImage> {
    unsafe {
        let rect = WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
        let lock = bmp.Lock(&rect, WICBitmapLockRead.0 as u32).ok()?;
        let stride = lock.GetStride().ok()? as usize;
        let mut size = 0u32;
        let mut ptr = std::ptr::null_mut();
        lock.GetDataPointer(&mut size, &mut ptr).ok()?;
        if ptr.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(ptr, size as usize);
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in 0..h as usize {
            let row = &data[y * stride..y * stride + w as usize * 4];
            pixels.extend(row.chunks_exact(4).map(|px| egui::Color32::from_rgb(px[2], px[1], px[0])));
        }
        Some(ColorImage::new([w as usize, h as usize], pixels))
    }
}

// ---------------------------------------------------------------------------
// Animated GIF

pub struct Gif {
    pub path: PathBuf,
    rx: Receiver<GifMsg>,
    frames: Vec<(Arc<ColorImage>, Duration)>,
    done: bool,
    pub paused: bool,
    index: usize,
    shown: usize,
    next_at: Instant,
    tex: Option<TextureHandle>,
    cancel: Arc<AtomicBool>,
}

enum GifMsg {
    Frame(ColorImage, Duration),
    Done,
    Failed,
}

/// Decoded frames are kept up to this many bytes (larger GIFs are scaled down).
const GIF_BUDGET: usize = 32 << 20;

impl Gif {
    pub fn new(path: &Path, ctx: &egui::Context, max_px: u32) -> Self {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c, k) = (path.to_path_buf(), ctx.clone(), cancel.clone());
        let _ = std::thread::Builder::new().name("gif".into()).spawn(move || {
            crate::shell::com_init();
            let ok = unsafe { decode_gif(&p, max_px, &tx, &c, &k) };
            let _ = tx.send(if ok { GifMsg::Done } else { GifMsg::Failed });
            c.request_repaint();
        });
        Self {
            path: path.to_path_buf(),
            rx,
            frames: Vec::new(),
            done: false,
            paused: false,
            index: 0,
            shown: usize::MAX,
            next_at: Instant::now(),
            tex: None,
            cancel,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn animated(&self) -> bool {
        self.frames.len() > 1 || !self.done
    }

    /// Advance the animation and return the frame to draw.
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<(TextureId, [usize; 2])> {
        for m in self.rx.try_iter() {
            match m {
                GifMsg::Frame(img, d) => self.frames.push((Arc::new(img), d)),
                GifMsg::Done => self.done = true,
                GifMsg::Failed => self.done = true,
            }
        }
        if self.frames.is_empty() {
            return None;
        }
        let now = Instant::now();
        if !self.paused && self.frames.len() > 1 && now >= self.next_at {
            let next = self.index + 1;
            if next < self.frames.len() {
                self.index = next;
            } else if self.done {
                self.index = 0;
            }
            self.next_at = now + self.frames[self.index].1;
        }
        if self.shown != self.index {
            self.shown = self.index;
            // Shared with the frame list: no per-frame copy.
            let img = self.frames[self.index].0.clone();
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture("gif-frame", img, TextureOptions::LINEAR)),
            }
        }
        if !self.paused && self.frames.len() > 1 {
            ctx.request_repaint_after(self.next_at.saturating_duration_since(now));
        }
        self.tex.as_ref().map(|t| (t.id(), self.frames[self.index].0.resolution()))
    }
}

impl Drop for Gif {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

unsafe fn meta_u32(q: &IWICMetadataQueryReader, name: &str) -> Option<u32> {
    unsafe {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut pv = PROPVARIANT::default();
        q.GetMetadataByName(PCWSTR(w.as_ptr()), &mut pv).ok()?;
        let inner = &pv.Anonymous.Anonymous;
        let v = match inner.vt {
            VT_UI1 => Some(inner.Anonymous.bVal as u32),
            VT_UI2 => Some(inner.Anonymous.uiVal as u32),
            VT_UI4 => Some(inner.Anonymous.ulVal),
            _ => None,
        };
        let _ = PropVariantClear(&mut pv);
        v
    }
}

unsafe fn to_rgba(f: &IWICImagingFactory, src: &IWICBitmapSource, w: u32, h: u32) -> Option<Vec<u8>> {
    unsafe {
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(src, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None::<&IWICPalette>, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf).ok()?;
        Some(buf)
    }
}

/// Decode and composite every frame (GIF frames are patches over the canvas).
unsafe fn decode_gif(path: &Path, max_px: u32, tx: &Sender<GifMsg>, ctx: &egui::Context, cancel: &AtomicBool) -> bool {
    unsafe {
        let Ok(f) = CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) else { return false };
        let w: Vec<u16> = path.as_os_str().encode_wide_vec();
        let Ok(dec) = f.CreateDecoderFromFilename(PCWSTR(w.as_ptr()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnLoad)
        else {
            return false;
        };
        let n = dec.GetFrameCount().unwrap_or(0);
        if n == 0 {
            return false;
        }
        let (mut cw, mut ch) = (0u32, 0u32);
        if let Ok(q) = dec.GetMetadataQueryReader() {
            cw = meta_u32(&q, "/logscrdesc/Width").unwrap_or(0);
            ch = meta_u32(&q, "/logscrdesc/Height").unwrap_or(0);
        }
        if cw == 0 || ch == 0 {
            let Ok(fr) = dec.GetFrame(0) else { return false };
            let _ = fr.GetSize(&mut cw, &mut ch);
        }
        if cw == 0 || ch == 0 {
            return false;
        }
        // Output size: fit max_px, then shrink further to keep all frames in budget.
        let mut scale = (max_px as f32 / cw.max(ch) as f32).min(1.0);
        let per_frame = (cw as f32 * ch as f32 * 4.0 * scale * scale) as usize;
        if per_frame * n as usize > GIF_BUDGET {
            scale *= ((GIF_BUDGET / n as usize) as f32 / per_frame as f32).sqrt();
        }
        let (ow, oh) = (((cw as f32 * scale) as u32).max(1), ((ch as f32 * scale) as u32).max(1));

        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        let mut saved: Option<Vec<u8>> = None;
        for i in 0..n {
            if cancel.load(Ordering::Relaxed) {
                return true;
            }
            let Ok(fr) = dec.GetFrame(i) else { break };
            let (mut fw, mut fh) = (0u32, 0u32);
            let _ = fr.GetSize(&mut fw, &mut fh);
            let (mut left, mut top, mut delay, mut disposal) = (0, 0, 10, 0);
            if let Ok(q) = fr.GetMetadataQueryReader() {
                left = meta_u32(&q, "/imgdesc/Left").unwrap_or(0);
                top = meta_u32(&q, "/imgdesc/Top").unwrap_or(0);
                delay = meta_u32(&q, "/grctlext/Delay").unwrap_or(10);
                disposal = meta_u32(&q, "/grctlext/Disposal").unwrap_or(0);
            }
            let Ok(src) = windows::core::Interface::cast::<IWICBitmapSource>(&fr) else { break };
            let Some(px) = to_rgba(&f, &src, fw, fh) else { break };
            if disposal == 3 {
                saved = Some(canvas.clone());
            }
            for y in 0..fh {
                let cy = top + y;
                if cy >= ch {
                    break;
                }
                for x in 0..fw {
                    let cx = left + x;
                    if cx >= cw {
                        break;
                    }
                    let s = ((y * fw + x) * 4) as usize;
                    if px[s + 3] == 0 {
                        continue;
                    }
                    let d = ((cy * cw + cx) * 4) as usize;
                    canvas[d..d + 4].copy_from_slice(&px[s..s + 4]);
                }
            }
            let img = scaled(&f, &canvas, cw, ch, ow, oh);
            // Browsers treat tiny delays as 100 ms.
            let ms = if delay < 2 { 100 } else { delay * 10 };
            if tx.send(GifMsg::Frame(img, Duration::from_millis(ms as u64))).is_err() {
                return true;
            }
            if i < 2 || i % 8 == 0 {
                ctx.request_repaint();
            }
            match disposal {
                2 => {
                    for y in top..(top + fh).min(ch) {
                        for x in left..(left + fw).min(cw) {
                            let d = ((y * cw + x) * 4) as usize;
                            canvas[d..d + 4].fill(0);
                        }
                    }
                }
                3 => {
                    if let Some(s) = saved.take() {
                        canvas = s;
                    }
                }
                _ => {}
            }
        }
        true
    }
}

unsafe fn scaled(f: &IWICImagingFactory, rgba: &[u8], w: u32, h: u32, ow: u32, oh: u32) -> ColorImage {
    if ow == w && oh == h {
        return ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba);
    }
    unsafe {
        let r = (|| -> Option<ColorImage> {
            let bmp = f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppRGBA, w * 4, rgba).ok()?;
            let sc = f.CreateBitmapScaler().ok()?;
            sc.Initialize(&bmp, ow, oh, WICBitmapInterpolationModeFant).ok()?;
            let mut out = vec![0u8; (ow * oh * 4) as usize];
            sc.CopyPixels(std::ptr::null(), ow * 4, &mut out).ok()?;
            Some(ColorImage::from_rgba_unmultiplied([ow as usize, oh as usize], &out))
        })();
        r.unwrap_or_else(|| ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba))
    }
}

trait WideVec {
    fn encode_wide_vec(&self) -> Vec<u16>;
}

impl WideVec for std::ffi::OsStr {
    fn encode_wide_vec(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(Some(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::MediaFoundation::*;

    /// Writes a short H.264 MP4 (a moving bar) to `out`.
    pub fn make_mp4(out: &Path, w: u32, h: u32, frames: u32) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let url: Vec<u16> = out.as_os_str().encode_wide_vec();
            let writer = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, None).unwrap();
            let fps = 30u64;
            let size = ((w as u64) << 32) | h as u64;
            let outt = MFCreateMediaType().unwrap();
            outt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            outt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
            outt.SetUINT32(&MF_MT_AVG_BITRATE, 800_000).unwrap();
            outt.SetUINT32(&MF_MT_INTERLACE_MODE, 2).unwrap();
            outt.SetUINT64(&MF_MT_FRAME_SIZE, size).unwrap();
            outt.SetUINT64(&MF_MT_FRAME_RATE, (fps << 32) | 1).unwrap();
            outt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1).unwrap();
            let idx = writer.AddStream(&outt).unwrap();
            let int = MFCreateMediaType().unwrap();
            int.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            int.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
            int.SetUINT32(&MF_MT_INTERLACE_MODE, 2).unwrap();
            int.SetUINT64(&MF_MT_FRAME_SIZE, size).unwrap();
            int.SetUINT64(&MF_MT_FRAME_RATE, (fps << 32) | 1).unwrap();
            int.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1).unwrap();
            writer.SetInputMediaType(idx, &int, None).unwrap();
            writer.BeginWriting().unwrap();
            let dur = 10_000_000 / fps as i64;
            for f in 0..frames {
                let len = w * h * 4;
                let buf = MFCreateMemoryBuffer(len).unwrap();
                let mut p = std::ptr::null_mut();
                buf.Lock(&mut p, None, None).unwrap();
                let px = std::slice::from_raw_parts_mut(p, len as usize);
                let bar = (f * w / frames.max(1)) as usize;
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let i = (y * w as usize + x) * 4;
                        let on = x.abs_diff(bar) < 24;
                        // BGRA, bottom-up doesn't matter for a test
                        px[i] = if on { 255 } else { 80 };
                        px[i + 1] = if on { 255 } else { (y * 255 / h as usize) as u8 };
                        px[i + 2] = if on { 255 } else { 40 };
                        px[i + 3] = 255;
                    }
                }
                buf.Unlock().unwrap();
                buf.SetCurrentLength(len).unwrap();
                let s = MFCreateSample().unwrap();
                s.AddBuffer(&buf).unwrap();
                s.SetSampleTime(f as i64 * dur).unwrap();
                s.SetSampleDuration(dur).unwrap();
                writer.WriteSample(idx, &s).unwrap();
            }
            writer.Finalize().unwrap();
        }
    }

    #[test]
    #[ignore]
    fn generate_samples() {
        let dir = PathBuf::from(std::env::var("NX_SAMPLES").unwrap_or_else(|_| std::env::temp_dir().join("nx-samples").display().to_string()));
        std::fs::create_dir_all(&dir).unwrap();
        let env = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let name = std::env::var("NX_NAME").unwrap_or_else(|_| "teste.mp4".into());
        make_mp4(&dir.join(name), env("NX_W", 640), env("NX_H", 360), env("NX_FRAMES", 150));
    }

    #[test]
    #[ignore]
    fn plays_video() {
        let dir = std::env::temp_dir().join(format!("nx-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = dir.join("t.mp4");
        make_mp4(&mp4, 320, 240, 60);
        let ctx = egui::Context::default();
        let mut p = Player::new_local(&mp4, &ctx, true, 256);
        let t = Instant::now();
        let mut got = None;
        while t.elapsed() < Duration::from_secs(10) {
            if let Some(f) = p.shared.frame.lock().unwrap().take() {
                got = Some(f);
                break;
            }
            if let Some(e) = p.status().error {
                panic!("{e}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let f = got.expect("no frame");
        assert_eq!(f.resolution(), [256, 192]);
        let st = p.status();
        assert!(st.has_video && st.duration > 1.5, "{st:?}");
        p.pause();
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

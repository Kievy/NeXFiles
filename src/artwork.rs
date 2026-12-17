//! One-shot artwork decoders, isolated from the UI and thumbnail workers.
use crate::host::{Buf, Cur, Helper};
use eframe::egui::ColorImage;
use std::{
    io::{Read, Seek},
    path::Path,
    time::Duration,
};
#[path = "mesh.rs"]
mod mesh;
#[path = "photoshop.rs"]
mod photoshop;

pub fn supported(ext: &str) -> bool {
    matches!(ext, "svg" | "eps" | "ai" | "psd" | "obj" | "stl")
}
fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}
pub fn handles(path: &Path) -> bool {
    supported(&extension(path))
}

pub fn thumbnail(path: &Path, px: u32) -> Option<ColorImage> {
    let (_helper, mut out) = Helper::spawn("--nx-art", path, &[px.to_string()])?;
    let mut header = [0; 8];
    out.read_exact(&mut header).ok()?;
    let mut cur = Cur(&header);
    let (w, h) = (cur.u32()?, cur.u32()?);
    if w == 0 || h == 0 || w.max(h) > 2048 {
        return None;
    }
    let mut raw = vec![0; (4 * w * h) as usize];
    out.read_exact(&mut raw).ok()?;
    Some(ColorImage::from_rgba_premultiplied(
        [w as usize, h as usize],
        &raw,
    ))
}

// Limit intermediate surfaces inside the disposable helper only.
fn limit_memory() -> windows_core::Result<()> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{JobObjects::*, Threading::GetCurrentProcess},
    };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = 512 << 20;
    unsafe {
        let job = CreateJobObjectW(None, windows::core::PCWSTR::null())?;
        let result = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
        .and_then(|_| AssignProcessToJobObject(job, GetCurrentProcess()));
        let _ = CloseHandle(job);
        result
    }
}

pub fn host_main(args: &[String]) -> i32 {
    let [name, px] = args else { return 2 };
    if limit_memory().is_err() {
        return 4;
    }
    // Bound even malformed geometry, codec stalls and PostScript loops.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(12));
        std::process::exit(3);
    });
    let Some(image) = decode(Path::new(name), px.parse().unwrap_or(256).clamp(16, 2048)) else {
        return 1;
    };
    let mut out = std::io::stdout().lock();
    use std::io::Write;
    let header = Buf::default()
        .u32(image.width() as u32)
        .u32(image.height() as u32);
    if out
        .write_all(&header.0)
        .and_then(|_| out.write_all(image.as_raw()))
        .and_then(|_| out.flush())
        .is_err()
    {
        return 1;
    }
    0
}

fn decode(path: &Path, px: u32) -> Option<ColorImage> {
    let mut file = std::fs::File::open(path).ok()?;
    let ext = extension(path);
    if ext == "psd" {
        return photoshop::read(std::io::BufReader::new(file), px as usize);
    }
    if ext == "ai" {
        let mut sig = [0; 5];
        file.read_exact(&mut sig).ok()?;
        if &sig == b"%PDF-" {
            return crate::pdf::first_page(path, px);
        }
        file.rewind().ok()?;
    }
    let mut bytes = Vec::new();
    let max = if ext == "svg" { 16 << 20 } else { 96 << 20 };
    if file.metadata().ok()?.len() > max {
        return None;
    }
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    match ext.as_str() {
        "svg" => svg(&bytes, px),
        "eps" | "ai" => postscript(&bytes, px),
        "obj" | "stl" => mesh::render(&bytes, ext == "stl", px as usize),
        _ => None,
    }
}

fn svg(bytes: &[u8], px: u32) -> Option<ColorImage> {
    use resvg::{tiny_skia, usvg};
    let fonts = usvg::FontdbResolver::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        db
    });
    let mut resolvers = usvg::Resolvers {
        font: &fonts,
        ..Default::default()
    };
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
    let tree = usvg::Tree::from_data(bytes, &Default::default(), &resolvers).ok()?;
    let size = tree.size();
    let scale = px as f32 / size.width().max(size.height());
    let dim = |x: f32| (scale * x).round().clamp(1., px as f32) as u32;
    let (w, h) = (dim(size.width()), dim(size.height()));
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pm.as_mut(),
    );
    Some(ColorImage::from_rgba_premultiplied(
        [w as usize, h as usize],
        pm.data(),
    ))
}

fn postscript(bytes: &[u8], px: u32) -> Option<ColorImage> {
    stet::deny_host_access();
    let mut ps = stet::Interpreter::builder()
        .safer()
        .suppress_output()
        .max_page_size(14400.)
        .build();
    ps.context().set_timeout(Some(Duration::from_secs(6)));
    ps.context().max_local_vm = 64 << 20;
    let header = String::from_utf8_lossy(&bytes[..bytes.len().min(16384)]);
    let side = header
        .lines()
        .find_map(|s| {
            let mut n = s
                .strip_prefix("%%BoundingBox:")?
                .split_whitespace()
                .map(str::parse::<f64>);
            let (x, y) = (n.next()?.ok()?, n.next()?.ok()?);
            Some((n.next()?.ok()? - x).max(n.next()?.ok()? - y))
        })
        .unwrap_or(792.);
    let dpi = (72. * px as f64 / side.max(1.)).clamp(1., 300.);
    let page = ps.render(bytes, dpi).ok()?.into_iter().next()?;
    let (w, h) = (page.width as usize, page.height as usize);
    if w.min(h) == 0 || w.max(h) > 8192 || page.rgba.len() != 4 * w * h {
        return None;
    }
    let scale = (px as f64 / w.max(h) as f64).min(1.);
    let (dw, dh) = (
        ((w as f64 * scale).round() as usize).max(1),
        ((h as f64 * scale).round() as usize).max(1),
    );
    let mut rgba = Vec::with_capacity(dw * dh * 4);
    for y in 0..dh {
        for x in 0..dw {
            let i = 4 * ((y * h / dh) * w + x * w / dw);
            rgba.extend_from_slice(&page.rgba[i..i + 4]);
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([dw, dh], &rgba))
}

#[test]
fn vectors() {
    let im=svg(br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="10" height="10" fill="red"/></svg>"#,64).unwrap();
    assert_eq!(im.resolution(), [64, 32]);
    assert_eq!(im.pixels()[0].r(), 255);
    assert_eq!(im.pixels()[63].a(), 0);
    let eps=b"%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 72 36\n%%EndComments\n1 0 0 setrgbcolor 0 0 72 36 rectfill\n%%EOF\n";
    let im = postscript(eps, 72).unwrap();
    assert_eq!(im.resolution(), [72, 36]);
    assert!(im.pixels().iter().any(|p| p.r() > 200 && p.g() < 50));
}

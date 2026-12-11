//! Asset helper for NeXFiles.
//!
//!   icongen app    <assets dir>   -> app.ico (16..256) + app-icon-256.png
//!   icongen sheet  <svg dir> <out.png> [bg]  -> contact sheet, alphabetical order

use resvg::{tiny_skia, usvg};
use std::path::{Path, PathBuf};

fn render(svg: &[u8], size: u32) -> tiny_skia::Pixmap {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default(), &usvg::Resolvers::default()).expect("parse svg");
    let mut pixmap = tiny_skia::Pixmap::new(size, size).unwrap();
    let s = size as f32 / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
    pixmap
}

fn write_ico(entries: &[(u32, Vec<u8>)], out: &Path) {
    let mut buf = Vec::new();
    buf.extend_from_slice(&[0, 0, 1, 0]);
    buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * entries.len() as u32;
    for (size, png) in entries {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        buf.extend_from_slice(&[dim, dim, 0, 0]);
        buf.extend_from_slice(&1u16.to_le_bytes()); // planes
        buf.extend_from_slice(&32u16.to_le_bytes()); // bpp
        buf.extend_from_slice(&(png.len() as u32).to_le_bytes());
        buf.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in entries {
        buf.extend_from_slice(png);
    }
    std::fs::write(out, buf).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("app") => {
            let dir = PathBuf::from(&args[2]);
            let svg = std::fs::read(dir.join("app-icon.svg")).unwrap();
            let sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
            let entries: Vec<_> = sizes
                .iter()
                .map(|&s| (s, render(&svg, s).encode_png().unwrap()))
                .collect();
            write_ico(&entries, &dir.join("app.ico"));
            render(&svg, 256).save_png(dir.join("app-icon-256.png")).unwrap();
            render(&svg, 64).save_png(dir.join("app-icon-64.png")).unwrap();
            println!("wrote app.ico, app-icon-256.png, app-icon-64.png");
        }
        Some("sheet") => {
            let mut files: Vec<_> = std::fs::read_dir(&args[2])
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "svg"))
                .collect();
            files.sort();
            let (cell, icon, cols) = (64u32, 32u32, 10u32);
            let rows = (files.len() as u32).div_ceil(cols);
            let mut sheet = tiny_skia::Pixmap::new(cols * cell, rows * cell).unwrap();
            sheet.fill(tiny_skia::Color::from_rgba8(24, 24, 27, 255));
            for (i, f) in files.iter().enumerate() {
                let px = render(&std::fs::read(f).unwrap(), icon);
                let (x, y) = ((i as u32 % cols) * cell, (i as u32 / cols) * cell);
                let off = ((cell - icon) / 2) as i32;
                sheet.draw_pixmap(
                    x as i32 + off,
                    y as i32 + off,
                    px.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            sheet.save_png(&args[3]).unwrap();
            for (i, f) in files.iter().enumerate() {
                print!("{}:{} ", i, f.file_stem().unwrap().to_string_lossy());
            }
            println!();
        }
        _ => eprintln!("usage: icongen app <assets> | icongen sheet <dir> <out.png>"),
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod csv_preview;
mod integration;
mod win_e;
mod artwork;
mod archive;
mod disk;
mod fileops;
mod jobs;
mod fonts;
mod fsmodel;
mod fx;
mod host;
mod highlight;
mod icons;
mod index;
mod lan;
mod media;
mod pdf;
mod lan_ui;
mod disk_ui;
mod tabs;
mod update;
mod overview;
mod preview;
mod editor;
mod custom_icon;
mod convert;
mod picker;
mod props;
mod recycle;
mod settings;
mod settings_ui;
mod shell;
mod sidebar;
mod theme;
mod thumbs;
mod util;
mod views;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    // Helper processes for heavy previews (see host.rs).
    if let Some(code) = host::dispatch() {
        std::process::exit(code);
    }
    crash_log();
    integration::upgrade();
    let settings = settings::Settings::load();
    let [w, h] = settings.window_size;
    let viewport = egui::ViewportBuilder::default()
        .with_title("NeXFiles")
        .with_app_id("NeXFiles")
        .with_decorations(false)
        .with_transparent(true)
        .with_inner_size([w.max(720.0), h.max(480.0)])
        .with_min_inner_size([720.0, 480.0])
        .with_maximized(settings.maximized)
        .with_icon(icons::app_icon_data(64))
        .with_drag_and_drop(true);
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native("NeXFiles", options, Box::new(|cc| Ok(Box::new(app::App::new(cc, settings)))))
}

/// Append every panic to `%LOCALAPPDATA%\NeXFiles\crash.log`, so a crash
/// on someone else's PC leaves something to look at.
fn crash_log() {
    std::panic::set_hook(Box::new(|info| {
        let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("NeXFiles")) else { return };
        let _ = std::fs::create_dir_all(&dir);
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let line = format!("[{when}] NeXFiles {} · thread {thread}: {info}\n", env!("CARGO_PKG_VERSION"));
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }));
}

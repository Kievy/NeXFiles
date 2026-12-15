//! Persistent user settings (%APPDATA%\NeXFiles\settings.json).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    Dark,
    Light,
    System,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backdrop {
    /// Opaque background painted by the app.
    Solid,
    /// Windows 11 Mica (tinted by the wallpaper).
    Mica,
    /// Mica Alt (stronger wallpaper tint).
    MicaAlt,
    /// Acrylic: translucent with blur.
    Acrylic,
}

impl Backdrop {
    pub fn is_translucent(self) -> bool {
        self != Backdrop::Solid
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Columns,
    List,
    Grid,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Density {
    Compact,
    Comfortable,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Modified,
    Kind,
    Size,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accent {
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
}

impl Accent {
    pub const ALL: [Accent; 8] = [
        Accent::Blue,
        Accent::Purple,
        Accent::Pink,
        Accent::Red,
        Accent::Orange,
        Accent::Yellow,
        Accent::Green,
        Accent::Graphite,
    ];

    pub fn rgb(self) -> [u8; 3] {
        match self {
            Accent::Blue => [0x2F, 0x7C, 0xF6],
            Accent::Purple => [0x8E, 0x5B, 0xF0],
            Accent::Pink => [0xE2, 0x4C, 0x9A],
            Accent::Red => [0xE5, 0x48, 0x4D],
            Accent::Orange => [0xF0, 0x7A, 0x24],
            Accent::Yellow => [0xD9, 0xA4, 0x06],
            Accent::Green => [0x2F, 0xA8, 0x5A],
            Accent::Graphite => [0x8A, 0x8A, 0x93],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Accent::Blue => "Azul",
            Accent::Purple => "Roxo",
            Accent::Pink => "Rosa",
            Accent::Red => "Vermelho",
            Accent::Orange => "Laranja",
            Accent::Yellow => "Amarelo",
            Accent::Green => "Verde",
            Accent::Graphite => "Grafite",
        }
    }
}

/// A font choice resolved to files, so startup doesn't need to scan system fonts.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct FontChoice {
    pub family: String,
    pub regular: Option<FontFile>,
    pub semibold: Option<FontFile>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct FontFile {
    pub path: PathBuf,
    pub index: u32,
    /// For variable fonts: the `wght` value to render at.
    pub weight: Option<f32>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    // Appearance
    pub theme: ThemeMode,
    pub backdrop: Backdrop,
    /// How opaque the tinted surfaces are over a translucent backdrop (0..1).
    pub tint_opacity: f32,
    pub accent: Accent,
    pub ui_font: FontChoice,
    pub mono_font: FontChoice,
    pub font_size: f32,

    // View
    pub view_mode: ViewMode,
    pub density: Density,
    pub grid_size: f32,
    pub show_hidden: bool,
    /// With hidden items shown, still hide protected OS files (hidden + system),
    /// like Explorer's "Hide protected operating system files".
    pub hide_protected: bool,
    pub show_extensions: bool,
    pub folders_first: bool,
    pub sort_key: SortKey,
    pub sort_desc: bool,
    pub show_preview: bool,
    pub show_sidebar: bool,
    pub sidebar_width: f32,
    pub column_width: f32,
    /// Width of the preview pane (draggable divider).
    pub preview_width: f32,

    // Preview
    pub preview_images: bool,
    pub preview_videos: bool,
    pub preview_code: bool,
    pub grid_thumbnails: bool,

    // Behaviour
    pub confirm_delete: bool,
    pub favorites: Vec<PathBuf>,
    /// Icon chosen for a pinned folder (path -> icon name).
    pub pin_icons: std::collections::BTreeMap<String, String>,
    /// Reopen the previous session's tabs at start-up.
    pub restore_tabs: bool,
    /// Tabs open at exit (folder of each pane).
    pub session: Vec<SessionTab>,
    pub session_active: usize,

    // Search index
    pub index_enabled: bool,
    /// Index every fixed drive instead of just the user folder.
    pub index_all_drives: bool,

    /// Folder icons take the accent colour.
    pub folder_accent: bool,
    /// Interface zoom (1.0 = 100%).
    pub ui_scale: f32,
    /// Film grain over the surfaces, 0..1.
    pub noise: f32,
    /// Accent gradient fading from the top of the window, 0..1.
    pub gradient: f32,
    /// Ordered (Bayer) dither fading from the top of the window, 0..1.
    pub dither: f32,
    /// Size of a dither dot in physical pixels.
    pub dither_px: u8,

    // Local network transfer
    /// Folder received files are saved to (Downloads when unset).
    pub lan_dest: Option<PathBuf>,
    /// Start the transfer server (stay visible on the LAN) at launch.
    pub lan_autostart: bool,

    /// Look for new releases on GitHub, download and install them.
    pub auto_update: bool,

    // Window
    pub window_size: [f32; 2],
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionTab {
    pub panes: Vec<PathBuf>,
    pub active: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            backdrop: Backdrop::Acrylic,
            tint_opacity: 0.62,
            accent: Accent::Blue,
            ui_font: FontChoice::default(),
            mono_font: FontChoice::default(),
            font_size: 13.0,
            view_mode: ViewMode::Columns,
            density: Density::Comfortable,
            grid_size: 96.0,
            show_hidden: false,
            hide_protected: true,
            show_extensions: true,
            folders_first: true,
            sort_key: SortKey::Name,
            sort_desc: false,
            show_preview: true,
            show_sidebar: true,
            sidebar_width: 240.0,
            column_width: 240.0,
            preview_width: 320.0,
            preview_images: true,
            preview_videos: true,
            preview_code: true,
            grid_thumbnails: true,
            confirm_delete: true,
            favorites: Vec::new(),
            pin_icons: Default::default(),
            restore_tabs: true,
            session: Vec::new(),
            session_active: 0,
            index_enabled: true,
            index_all_drives: false,
            folder_accent: true,
            ui_scale: 1.0,
            noise: 0.0,
            gradient: 0.0,
            dither: 0.0,
            dither_px: 2,
            lan_dest: None,
            lan_autostart: false,
            auto_update: true,
            window_size: [1184.0, 720.0],
            maximized: false,
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("NeXFiles").join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn row_height(&self) -> f32 {
        match self.density {
            Density::Compact => 24.0,
            Density::Comfortable => 32.0,
        }
    }
}

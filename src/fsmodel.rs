//! Directory entries, file kinds and background directory listing.

use crate::icons::{Glyph, Icon, Ico};
use crate::settings::SortKey;
use std::cmp::Ordering;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_DIRECTORY: u32 = 0x10;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Folder,
    Image,
    Model,
    Video,
    Audio,
    Code,
    Text,
    Document,
    Spreadsheet,
    Presentation,
    Pdf,
    Archive,
    Executable,
    Shortcut,
    Font,
    DiskImage,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Folder => "Pasta",
            Kind::Image => "Imagem",
            Kind::Model => "Modelo 3D",
            Kind::Video => "Vídeo",
            Kind::Audio => "Áudio",
            Kind::Code => "Código",
            Kind::Text => "Texto",
            Kind::Document => "Documento",
            Kind::Spreadsheet => "Planilha",
            Kind::Presentation => "Apresentação",
            Kind::Pdf => "PDF",
            Kind::Archive => "Arquivo compactado",
            Kind::Executable => "Aplicativo",
            Kind::Shortcut => "Atalho",
            Kind::Font => "Fonte",
            Kind::DiskImage => "Imagem de disco",
            Kind::Other => "Arquivo",
        }
    }

    /// Whether Windows' shell icon is better than ours (app icons, shortcuts).
    pub fn wants_shell_icon(self) -> bool {
        matches!(self, Kind::Executable | Kind::Shortcut)
    }

    pub fn has_thumbnail(self) -> bool {
        matches!(self, Kind::Image | Kind::Model | Kind::Video | Kind::Pdf)
    }
}

pub fn kind_of(ext: &str) -> Kind {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "heic" | "heif" | "avif"
        | "svg" | "ai" | "eps" | "psd" | "raw" | "cr2" | "nef" | "dng" | "jfif" => Kind::Image,
        "obj" | "stl" => Kind::Model,
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "mpg" | "mpeg" | "3gp" => Kind::Video,
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "mid" | "midi" => Kind::Audio,
        "pdf" => Kind::Pdf,
        "doc" | "docx" | "odt" | "rtf" | "pages" | "epub" => Kind::Document,
        "xls" | "xlsx" | "ods" | "csv" | "tsv" | "numbers" => Kind::Spreadsheet,
        "ppt" | "pptx" | "odp" | "key" => Kind::Presentation,
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "cab" => Kind::Archive,
        "exe" | "msi" | "bat" | "cmd" | "com" | "appx" | "msix" => Kind::Executable,
        "lnk" | "url" | "appref-ms" => Kind::Shortcut,
        "ttf" | "otf" | "woff" | "woff2" | "ttc" | "fon" => Kind::Font,
        "iso" | "img" | "vhd" | "vhdx" | "dmg" => Kind::DiskImage,
        "txt" | "log" | "md" | "markdown" | "rst" | "nfo" | "srt" | "vtt" => Kind::Text,
        _ if lang_of(ext).is_some() => Kind::Code,
        _ => Kind::Other,
    }
}

/// Language id for code files (used by the highlighter and for glyphs).
pub fn lang_of(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "rs" => "rust",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "ts" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "py" | "pyw" | "pyi" => "python",
        "java" => "java",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "csharp",
        "go" => "go",
        "html" | "htm" | "xhtml" => "html",
        "xml" | "xaml" | "csproj" | "vcxproj" | "props" | "plist" | "resx" | "manifest" => "xml",
        "css" => "css",
        "scss" | "sass" | "less" => "scss",
        "json" | "jsonc" | "json5" | "ipynb" => "json",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "ini" | "cfg" | "conf" | "properties" | "env" | "editorconfig" | "gitignore" | "gitattributes" => "ini",
        "php" => "php",
        "rb" => "ruby",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "dart" => "dart",
        "lua" => "lua",
        "sql" => "sql",
        "ps1" | "psm1" | "psd1" => "powershell",
        "sh" | "bash" | "zsh" | "fish" => "shell",
        "vue" => "vue",
        "svelte" => "svelte",
        "hs" => "haskell",
        "scala" => "scala",
        "zig" => "zig",
        "ex" | "exs" => "elixir",
        "pl" | "pm" => "perl",
        "r" => "r",
        "jl" => "julia",
        "gradle" => "gradle",
        "cmake" => "cmake",
        "nix" => "nix",
        "graphql" | "gql" => "graphql",
        "vim" => "vim",
        "tex" => "tex",
        "dockerfile" => "docker",
        "prisma" => "prisma",
        "gd" => "godot",
        "wat" => "wasm",
        "diff" | "patch" => "diff",
        "lock" => "lock",
        _ => return None,
    })
}

fn glyph_for_lang(lang: &str) -> Option<Glyph> {
    Some(match lang {
        "rust" => Glyph::Rust,
        "js" => Glyph::Js,
        "jsx" => Glyph::Jsx,
        "ts" => Glyph::Ts,
        "tsx" => Glyph::Tsx,
        "python" => Glyph::Python,
        "java" => Glyph::Java,
        "c" => Glyph::C,
        "cpp" => Glyph::Cpp,
        "csharp" => Glyph::Csharp,
        "go" => Glyph::Go,
        "html" => Glyph::Html5,
        "css" => Glyph::Css3,
        "scss" => Glyph::Sass,
        "json" => Glyph::Json,
        "yaml" => Glyph::Yaml,
        "toml" => Glyph::Toml,
        "ini" => Glyph::Config,
        "php" => Glyph::Php,
        "ruby" => Glyph::Ruby,
        "swift" => Glyph::Swift,
        "kotlin" => Glyph::Kotlin,
        "dart" => Glyph::Dart,
        "lua" => Glyph::Lua,
        "sql" => Glyph::Sql,
        "powershell" => Glyph::Powershell,
        "shell" => Glyph::Terminal,
        "vue" => Glyph::Vue,
        "svelte" => Glyph::Svelte,
        "haskell" => Glyph::Haskell,
        "scala" => Glyph::Scala,
        "zig" => Glyph::Zig,
        "elixir" => Glyph::Elixir,
        "perl" => Glyph::Perl,
        "r" => Glyph::R,
        "julia" => Glyph::Julia,
        "gradle" => Glyph::Gradle,
        "cmake" => Glyph::Cmake,
        "nix" => Glyph::Nix,
        "graphql" => Glyph::Graphql,
        "vim" => Glyph::Vim,
        "tex" => Glyph::Tex,
        "docker" => Glyph::Docker,
        "prisma" => Glyph::Prisma,
        "godot" => Glyph::Godot,
        "wasm" => Glyph::Wasm,
        "diff" => Glyph::Diff,
        "lock" => Glyph::Lock,
        "xml" => Glyph::Code,
        _ => return None,
    })
}

/// Brand-ish tint per language (kept soft so the UI stays calm).
fn lang_color(lang: &str) -> [u8; 3] {
    match lang {
        "rust" => [0xE0, 0x8A, 0x5C],
        "js" | "jsx" => [0xF0, 0xD0, 0x4A],
        "ts" | "tsx" => [0x4A, 0x9B, 0xF0],
        "python" => [0x6A, 0xA8, 0xE8],
        "java" | "kotlin" => [0xE8, 0x8A, 0x4A],
        "c" | "cpp" => [0x6C, 0x9E, 0xF0],
        "csharp" => [0xA8, 0x7A, 0xF0],
        "go" => [0x5C, 0xC8, 0xE0],
        "html" | "xml" => [0xF0, 0x7A, 0x5A],
        "css" | "scss" => [0x6C, 0x8C, 0xF0],
        "json" | "yaml" | "toml" | "ini" | "lock" => [0xD8, 0xB8, 0x5A],
        "php" => [0x8C, 0x94, 0xD8],
        "ruby" => [0xE0, 0x5A, 0x5A],
        "swift" => [0xF0, 0x80, 0x50],
        "dart" => [0x50, 0xB8, 0xE8],
        "lua" => [0x6A, 0x7A, 0xE8],
        "sql" => [0xE0, 0xA0, 0x50],
        "powershell" | "shell" => [0x7A, 0xC8, 0x8A],
        "vue" => [0x5C, 0xC8, 0x8A],
        "svelte" => [0xF0, 0x6A, 0x3A],
        "docker" => [0x4A, 0xA8, 0xE8],
        _ => [0xA0, 0xA8, 0xB8],
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub lower: String,
    pub path: PathBuf,
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub hidden: bool,
    /// Protected OS file: hidden *and* system.
    pub protected: bool,
    pub kind: Kind,
}

impl Entry {
    pub fn from_path(path: &Path) -> Option<Entry> {
        let md = std::fs::metadata(path).ok()?;
        Some(Self::build(path.to_path_buf(), &md))
    }

    fn build(path: PathBuf, md: &std::fs::Metadata) -> Entry {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let lower = name.to_lowercase();
        let attrs = md.file_attributes();
        let is_dir = attrs & ATTR_DIRECTORY != 0;
        let ext = if is_dir {
            String::new()
        } else {
            match path.extension() {
                Some(e) => e.to_string_lossy().to_lowercase(),
                // Extension-less well-known files.
                None => match lower.as_str() {
                    "dockerfile" => "dockerfile".into(),
                    "makefile" => "cmake".into(),
                    _ => String::new(),
                },
            }
        };
        let kind = if is_dir { Kind::Folder } else { kind_of(&ext) };
        Entry {
            lower,
            name,
            path,
            is_dir,
            size: if is_dir { 0 } else { md.len() },
            modified: md.modified().ok(),
            created: md.created().ok(),
            hidden: attrs & (ATTR_HIDDEN | ATTR_SYSTEM) != 0,
            protected: attrs & ATTR_HIDDEN != 0 && attrs & ATTR_SYSTEM != 0,
            kind,
            ext,
        }
    }

    /// Whether the entry is listed with these view settings.
    pub fn visible(&self, show_hidden: bool, hide_protected: bool) -> bool {
        !self.hidden || (show_hidden && !(hide_protected && self.protected))
    }

    pub fn display_name(&self, show_ext: bool) -> &str {
        if show_ext || self.is_dir || self.ext.is_empty() {
            return &self.name;
        }
        match self.name.rfind('.') {
            Some(i) if i > 0 => &self.name[..i],
            _ => &self.name,
        }
    }

    pub fn kind_label(&self) -> String {
        match self.kind {
            Kind::Folder => "Pasta".into(),
            Kind::Code | Kind::Other if !self.ext.is_empty() => format!("Arquivo {}", self.ext.to_uppercase()),
            k => k.label().into(),
        }
    }

    /// Icon and tint for this entry.
    pub fn icon(&self, pal: &crate::theme::Palette) -> (Ico, eframe::egui::Color32) {
        use eframe::egui::Color32;
        let soft = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
        match self.kind {
            Kind::Folder => (Icon::FolderFilled.into(), pal.folder),
            Kind::Image | Kind::Model => (Icon::Gallery.into(), soft([0xB0, 0x8C, 0xF0])),
            Kind::Video => (Icon::Video.into(), soft([0xF0, 0x7A, 0xA8])),
            Kind::Audio => (Icon::MusicNote.into(), soft([0xF0, 0xA0, 0x50])),
            Kind::Pdf => (Icon::FilePdf.into(), soft([0xF0, 0x6A, 0x6A])),
            Kind::Archive => (Icon::FileZip.into(), soft([0xE0, 0xB8, 0x50])),
            Kind::Document => (Glyph::Word.into(), soft([0x5A, 0x9A, 0xF0])),
            Kind::Spreadsheet => (Glyph::Excel.into(), soft([0x4A, 0xC0, 0x7A])),
            Kind::Presentation => (Glyph::Powerpoint.into(), soft([0xF0, 0x84, 0x5A])),
            Kind::Executable => (Icon::Window.into(), pal.text_2),
            Kind::Shortcut => (Icon::Link.into(), pal.text_2),
            Kind::Font => (Icon::Text.into(), pal.text_2),
            Kind::DiskImage => (Icon::Database.into(), pal.text_2),
            Kind::Text => match self.ext.as_str() {
                "md" | "markdown" => (Glyph::Markdown.into(), pal.text_2),
                _ => (Icon::DocumentText.into(), pal.text_2),
            },
            Kind::Code => {
                let lang = lang_of(&self.ext).unwrap_or("");
                match glyph_for_lang(lang) {
                    Some(g) => (g.into(), soft(lang_color(lang))),
                    None => (Icon::DocumentCode.into(), pal.text_2),
                }
            }
            Kind::Other => (Icon::Document.into(), pal.text_2),
        }
    }
}

pub fn read_dir(path: &Path) -> std::io::Result<Vec<Entry>> {
    let rd = std::fs::read_dir(path)?;
    let mut out = Vec::with_capacity(64);
    for de in rd.flatten() {
        // On Windows the DirEntry metadata comes from FindNextFile: no extra syscall.
        if let Ok(md) = de.metadata() {
            out.push(Entry::build(de.path(), &md));
        }
    }
    Ok(out)
}

/// Stable order used for display.
pub fn compare(a: &Entry, b: &Entry, key: SortKey, desc: bool, folders_first: bool) -> Ordering {
    if folders_first && a.is_dir != b.is_dir {
        return if a.is_dir { Ordering::Less } else { Ordering::Greater };
    }
    let o = match key {
        SortKey::Name => natural_cmp(&a.lower, &b.lower),
        SortKey::Modified => a.modified.cmp(&b.modified).then_with(|| natural_cmp(&a.lower, &b.lower)),
        SortKey::Kind => a.kind_label().cmp(&b.kind_label()).then_with(|| natural_cmp(&a.lower, &b.lower)),
        SortKey::Size => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.lower, &b.lower)),
    };
    if desc { o.reverse() } else { o }
}

/// "file2" < "file10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    // UTF-8 byte order matches scalar order. Borrow digit runs instead of
    // allocating strings or parsing integers that could overflow.
    fn digits(s: &[u8]) -> (&[u8], &[u8]) {
        let mut end = 1;
        while end < s.len() && s[end].is_ascii_digit() { end += 1; }
        let mut start = 0;
        while start < end && s[start] == b'0' { start += 1; }
        (&s[start..end], &s[end..])
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (na, ra) = digits(a);
            let (nb, rb) = digits(b);
            let order = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if order != Ordering::Equal { return order; }
            (a, b) = (ra, rb);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[1..], &b[1..]);
        }
    }
    a.len().cmp(&b.len())
}

// ---------------------------------------------------------------------------
// Background listing

pub struct Listing {
    pub path: PathBuf,
    pub result: Result<Vec<Entry>, String>,
}

pub struct Lister {
    tx: Sender<Listing>,
    pub rx: Receiver<Listing>,
    ctx: eframe::egui::Context,
}

impl Lister {
    pub fn new(ctx: eframe::egui::Context) -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, ctx }
    }

    pub fn request(&self, path: PathBuf) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = read_dir(&path).map_err(|e| io_message(&e));
            let _ = tx.send(Listing { path, result });
            ctx.request_repaint();
        });
    }
}

pub fn io_message(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "Acesso negado".into(),
        std::io::ErrorKind::NotFound => "Pasta não encontrada".into(),
        _ => e.to_string(),
    }
}

/// A loaded directory plus a cached display order.
pub struct DirState {
    pub entries: Arc<Vec<Entry>>,
    pub loading: bool,
    pub error: Option<String>,
    pub mtime: Option<SystemTime>,
    order_key: Option<OrderKey>,
    pub order: Arc<Vec<u32>>,
}

#[derive(Clone, PartialEq)]
pub struct OrderKey {
    pub sort: SortKey,
    pub desc: bool,
    pub folders_first: bool,
    pub show_hidden: bool,
    pub hide_protected: bool,
    pub filter: String,
}

impl DirState {
    pub fn loading() -> Self {
        Self {
            entries: Arc::new(Vec::new()),
            loading: true,
            error: None,
            mtime: None,
            order_key: None,
            order: Arc::new(Vec::new()),
        }
    }

    pub fn set(&mut self, path: &Path, result: Result<Vec<Entry>, String>) {
        self.loading = false;
        self.mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        match result {
            Ok(v) => {
                self.entries = Arc::new(v);
                self.error = None;
            }
            Err(e) => {
                self.entries = Arc::new(Vec::new());
                self.error = Some(e);
            }
        }
        self.order_key = None;
    }

    /// Indices of visible entries in display order (cached until inputs change).
    pub fn ordered(&mut self, key: &OrderKey) -> Arc<Vec<u32>> {
        if self.order_key.as_ref() != Some(key) {
            let f = key.filter.to_lowercase();
            let mut idx: Vec<u32> = (0..self.entries.len() as u32)
                .filter(|&i| {
                    let e = &self.entries[i as usize];
                    e.visible(key.show_hidden, key.hide_protected) && (f.is_empty() || e.lower.contains(&f))
                })
                .collect();
            let es = &self.entries;
            idx.sort_by(|&a, &b| compare(&es[a as usize], &es[b as usize], key.sort, key.desc, key.folders_first));
            self.order = Arc::new(idx);
            self.order_key = Some(key.clone());
        }
        self.order.clone()
    }
}

#[test]
fn natural_order_handles_numbers_and_unicode() {
    use Ordering::*;
    for (a,b,order) in [
        ("foto2", "foto10", Less), ("á000", "á0", Equal), ("a02b5", "a2b04", Greater),
        ("file999999999999999999999", "file1000000000000000000000", Less),
        ("ação", "ação1", Less), ("🌅1", "🌆1", Less), ("", "", Equal),
    ] {
        assert_eq!(natural_cmp(a,b),order);
        assert_eq!(natural_cmp(b,a),order.reverse());
    }
}

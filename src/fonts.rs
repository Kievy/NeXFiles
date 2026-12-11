//! UI / code font selection. Chosen fonts are stored as resolved files in the
//! settings so startup never needs to enumerate the system fonts; the
//! enumeration (via fontique) only runs when the settings font list is opened.

use crate::settings::{FontChoice, FontFile};
use crate::theme::SEMIBOLD;
use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fonts_dir() -> PathBuf {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    win.join("Fonts")
}

fn file(path: PathBuf, weight: Option<f32>) -> Option<FontFile> {
    path.exists().then_some(FontFile { path, index: 0, weight })
}

pub fn default_ui_font() -> FontChoice {
    let dir = fonts_dir();
    // Windows 11 ships Segoe UI Variable (with a weight axis).
    let var = dir.join("SegUIVar.ttf");
    if var.exists() {
        return FontChoice {
            family: "Segoe UI Variable".into(),
            regular: file(var.clone(), Some(400.0)),
            semibold: file(var, Some(600.0)),
        };
    }
    FontChoice {
        family: "Segoe UI".into(),
        regular: file(dir.join("segoeui.ttf"), None),
        semibold: file(dir.join("seguisb.ttf"), None),
    }
}

pub fn default_mono_font() -> FontChoice {
    let dir = fonts_dir();
    for (family, f) in [("Cascadia Mono", "CascadiaMono.ttf"), ("Cascadia Code", "CascadiaCode.ttf"), ("Consolas", "consola.ttf")] {
        let p = dir.join(f);
        if p.exists() {
            let weight = f.starts_with("Cascadia").then_some(400.0);
            return FontChoice { family: family.into(), regular: file(p, weight), semibold: None };
        }
    }
    FontChoice::default()
}

fn load(f: &FontFile, blobs: &mut HashMap<PathBuf, Arc<Vec<u8>>>) -> Option<FontData> {
    let blob = match blobs.get(&f.path) {
        Some(b) => b.clone(),
        None => {
            let b = Arc::new(std::fs::read(&f.path).ok()?);
            blobs.insert(f.path.clone(), b.clone());
            b
        }
    };
    let mut data = FontData::from_blob(blob, f.index);
    if let Some(w) = f.weight {
        data.tweak.coords = egui::epaint::text::VariationCoords::new([(*b"wght", w)]);
    }
    Some(data)
}

pub fn build_definitions(ui: &FontChoice, mono: &FontChoice) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let mut blobs = HashMap::new();
    let ui = if ui.regular.is_some() { ui.clone() } else { default_ui_font() };
    let mono = if mono.regular.is_some() { mono.clone() } else { default_mono_font() };

    let mut prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(d) = ui.regular.as_ref().and_then(|f| load(f, &mut blobs)) {
        defs.font_data.insert("ui-regular".into(), Arc::new(d));
        prop.insert(0, "ui-regular".into());
    }
    let mut semi = prop.clone();
    if let Some(d) = ui.semibold.as_ref().and_then(|f| load(f, &mut blobs)) {
        defs.font_data.insert("ui-semibold".into(), Arc::new(d));
        semi.insert(0, "ui-semibold".into());
    }
    defs.families.insert(FontFamily::Proportional, prop);
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);

    if let Some(d) = mono.regular.as_ref().and_then(|f| load(f, &mut blobs)) {
        defs.font_data.insert("mono".into(), Arc::new(d));
        defs.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    defs
}

pub fn apply(ctx: &egui::Context, ui: &FontChoice, mono: &FontChoice) {
    ctx.set_fonts(build_definitions(ui, mono));
}

/// One installed family, resolved to the files we'd load for it.
#[derive(Clone, Debug)]
pub struct FamilyEntry {
    pub choice: FontChoice,
    pub lower: String,
}

/// Enumerate installed font families. Takes a few hundred ms: call off-thread.
pub fn scan_system_fonts() -> Vec<FamilyEntry> {
    use fontique::{Collection, CollectionOptions, FontStyle, SourceKind};
    let mut coll = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut names: Vec<String> = coll.family_names().map(str::to_string).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if name.starts_with('@') {
            continue;
        }
        let Some(id) = coll.family_id(&name) else { continue };
        let Some(fam) = coll.family(id) else { continue };
        let fonts: Vec<_> = fam.fonts().iter().filter(|f| f.style() == FontStyle::Normal).cloned().collect();
        if fonts.is_empty() {
            continue;
        }
        let to_file = |f: &fontique::FontInfo, w: f32| -> Option<FontFile> {
            let path: &Path = match f.source().kind() {
                SourceKind::Path(p) => p,
                _ => return None,
            };
            let var = f.axes().iter().any(|a| a.tag.to_be_bytes() == *b"wght" && a.min <= w && a.max >= w);
            Some(FontFile { path: path.to_path_buf(), index: f.index(), weight: var.then_some(w) })
        };
        let nearest = |target: f32| {
            fonts.iter().min_by(|a, b| {
                let da = (a.weight().value() - target).abs();
                let db = (b.weight().value() - target).abs();
                da.total_cmp(&db)
            })
        };
        let Some(reg) = nearest(400.0) else { continue };
        let Some(regular) = to_file(reg, 400.0) else { continue };
        let semibold = if regular.weight.is_some() {
            to_file(reg, 600.0)
        } else {
            nearest(600.0).filter(|f| f.weight().value() >= 550.0).and_then(|f| to_file(f, 600.0))
        };
        out.push(FamilyEntry {
            lower: name.to_lowercase(),
            choice: FontChoice { family: name, regular: Some(regular), semibold },
        });
    }
    out
}

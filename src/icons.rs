//! Keyline Icons (https://keylineicons.com, MIT) plus language logos for file
//! types, rasterized on demand with resvg
//! at the exact pixel size needed and cached as white textures that are tinted
//! when painted.

use eframe::egui::{self, Color32, ColorImage, Painter, Rect, TextureHandle, TextureOptions, pos2};
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

include!(concat!(env!("OUT_DIR"), "/icons_gen.rs"));

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ico {
    Ui(Icon),
    File(Glyph),
}

impl From<Icon> for Ico {
    fn from(i: Icon) -> Self {
        Ico::Ui(i)
    }
}

impl From<Glyph> for Ico {
    fn from(g: Glyph) -> Self {
        Ico::File(g)
    }
}

impl Ico {
    fn svg(self) -> &'static [u8] {
        match self {
            Ico::Ui(i) => i.svg(),
            Ico::File(g) => g.svg(),
        }
    }
}

static CACHE: LazyLock<Mutex<HashMap<(Ico, u32), TextureHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub const APP_ICON_SVG: &[u8] = include_bytes!("../assets/app-icon.svg");

pub(crate) fn render(svg: &[u8], px: u32) -> Option<tiny_skia::Pixmap> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
    let mut pm = tiny_skia::Pixmap::new(px, px)?;
    let s = px as f32 / tree.size().width().max(tree.size().height());
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    Some(pm)
}

pub fn rasterize(svg: &[u8], px: u32) -> ColorImage {
    match render(svg, px) {
        Some(pm) => ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data()),
        None => ColorImage::new([1, 1], vec![Color32::TRANSPARENT]),
    }
}

/// Window icon (unmultiplied RGBA as winit wants it).
pub fn app_icon_data(px: u32) -> egui::IconData {
    let pm = render(APP_ICON_SVG, px).expect("app icon renders");
    let rgba = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    egui::IconData { rgba, width: px, height: px }
}

pub fn texture(ctx: &egui::Context, ico: Ico, px: u32) -> egui::TextureId {
    let mut cache = CACHE.lock().unwrap();
    if let Some(t) = cache.get(&(ico, px)) {
        return t.id();
    }
    let tex = ctx.load_texture(format!("icon-{ico:?}-{px}"), rasterize(ico.svg(), px), TextureOptions::LINEAR);
    let id = tex.id();
    cache.insert((ico, px), tex);
    id
}

static APP_TEX: LazyLock<Mutex<Option<TextureHandle>>> = LazyLock::new(|| Mutex::new(None));

pub fn app_texture(ctx: &egui::Context) -> egui::TextureId {
    let mut t = APP_TEX.lock().unwrap();
    t.get_or_insert_with(|| ctx.load_texture("app-icon", rasterize(APP_ICON_SVG, 128), TextureOptions::LINEAR))
        .id()
}

/// Snap a rect to the physical pixel grid so 1.5px strokes stay crisp.
pub fn snap(rect: Rect, ppp: f32) -> Rect {
    let min = pos2((rect.min.x * ppp).round() / ppp, (rect.min.y * ppp).round() / ppp);
    Rect::from_min_size(min, rect.size())
}

const UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

pub fn paint(painter: &Painter, ico: impl Into<Ico>, rect: Rect, color: Color32) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point();
    let rect = snap(rect, ppp);
    let px = (rect.width() * ppp).round().max(1.0) as u32;
    let id = texture(ctx, ico.into(), px);
    painter.image(id, rect, UV, color);
}

/// Paint an icon of `size` points centered in `rect`.
pub fn paint_centered(painter: &Painter, ico: impl Into<Ico>, rect: Rect, size: f32, color: Color32) {
    paint(painter, ico, Rect::from_center_size(rect.center(), egui::vec2(size, size)), color);
}

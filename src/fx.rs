//! Surface effects: film grain (noise), an ordered dither and a top-to-bottom
//! accent gradient,
//! both adjustable in Settings → Aparência. Painted as textured rects so
//! rounded corners clip them, and anchored to the window so neighbouring
//! surfaces line up.

use crate::settings::Settings;
use crate::theme::Palette;
use eframe::egui::{self, Color32, ColorImage, CornerRadius, Painter, Rect, TextureHandle, TextureOptions, epaint::RectShape, pos2};
use std::sync::{LazyLock, Mutex};

const TILE: usize = 128;

/// Bayer 8×8 threshold map.
const BAYER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Dither texture: 8 dots wide (repeats sideways), one row per dot down the
/// window; dots thin out from full at the top to none at the bottom.
/// Rebuilt when the window height or dot size changes.
static DITHER: LazyLock<Mutex<Option<((u32, u8), TextureHandle)>>> = LazyLock::new(|| Mutex::new(None));

fn dither_texture(ctx: &egui::Context, rows: u32, dot: u8) -> egui::TextureId {
    let mut d = DITHER.lock().unwrap();
    if let Some((key, t)) = d.as_ref() {
        if *key == (rows, dot) {
            return t.id();
        }
    }
    let rows_us = rows.max(1) as usize;
    let mut px = Vec::with_capacity(8 * rows_us);
    for y in 0..rows_us {
        let t = 1.0 - y as f32 / rows_us as f32;
        let level = t * t * 64.0;
        for x in 0..8 {
            let on = (BAYER[y % 8][x] as f32) < level;
            px.push(if on { Color32::WHITE } else { Color32::TRANSPARENT });
        }
    }
    let tex = ctx.load_texture("fx-dither", ColorImage::new([8, rows_us], px), TextureOptions::NEAREST_REPEAT);
    let id = tex.id();
    *d = Some(((rows, dot), tex));
    id
}

static TEX: LazyLock<Mutex<Option<(TextureHandle, TextureHandle)>>> = LazyLock::new(|| Mutex::new(None));

fn textures(ctx: &egui::Context) -> (egui::TextureId, egui::TextureId) {
    let mut t = TEX.lock().unwrap();
    let (noise, grad) = t.get_or_insert_with(|| {
        // Grain: random light and dark specks (premultiplied).
        let mut seed: u32 = 0x9E37_79B9;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let px: Vec<Color32> = (0..TILE * TILE)
            .map(|_| {
                let r = next();
                let a = (r & 0xFF) as u8;
                if r & 0x100 == 0 { Color32::from_rgba_premultiplied(a, a, a, a) } else { Color32::from_rgba_premultiplied(0, 0, 0, a) }
            })
            .collect();
        let noise = ctx.load_texture("fx-noise", ColorImage::new([TILE, TILE], px), TextureOptions::NEAREST_REPEAT);
        // Vertical ramp, opaque at the top (smooth falloff).
        let h = 256;
        let px: Vec<Color32> = (0..h)
            .map(|y| {
                let t = 1.0 - y as f32 / (h - 1) as f32;
                let a = (t * t * 255.0).round() as u8;
                Color32::from_rgba_premultiplied(a, a, a, a)
            })
            .collect();
        let grad = ctx.load_texture("fx-gradient", ColorImage::new([1, h], px), TextureOptions::LINEAR);
        (noise, grad)
    });
    (noise.id(), grad.id())
}

/// Paint the effects over `rect` (already filled with its background).
pub fn paint(painter: &Painter, rect: Rect, corner: CornerRadius, s: &Settings, pal: &Palette) {
    if s.noise <= 0.0 && s.gradient <= 0.0 && s.dither <= 0.0 {
        return;
    }
    let ctx = painter.ctx();
    let window = ctx.content_rect();
    let (noise, grad) = textures(ctx);
    if s.gradient > 0.0 {
        let h = window.height().max(1.0);
        let v0 = (rect.min.y - window.min.y) / h;
        let v1 = (rect.max.y - window.min.y) / h;
        let strength = s.gradient.clamp(0.0, 1.0) * if pal.dark { 0.42 } else { 0.30 };
        let tint = pal.accent.gamma_multiply(strength);
        painter.add(RectShape::filled(rect, corner, tint).with_texture(grad, Rect::from_min_max(pos2(0.0, v0), pos2(1.0, v1))));
    }
    if s.dither > 0.0 {
        let ppp = ctx.pixels_per_point();
        let dot = s.dither_px.clamp(1, 8);
        let dot_pts = dot as f32 / ppp;
        let rows = (window.height() / dot_pts).ceil().max(1.0) as u32;
        let tex = dither_texture(ctx, rows, dot);
        let uv = Rect::from_min_max(
            pos2((rect.min.x - window.min.x) / dot_pts / 8.0, (rect.min.y - window.min.y) / dot_pts / rows as f32),
            pos2((rect.max.x - window.min.x) / dot_pts / 8.0, (rect.max.y - window.min.y) / dot_pts / rows as f32),
        );
        let strength = s.dither.clamp(0.0, 1.0) * if pal.dark { 0.35 } else { 0.28 };
        painter.add(RectShape::filled(rect, corner, pal.accent.gamma_multiply(strength)).with_texture(tex, uv));
    }
    if s.noise > 0.0 {
        let ppp = ctx.pixels_per_point();
        let t = TILE as f32 / ppp;
        let uv = Rect::from_min_max(
            pos2((rect.min.x - window.min.x) / t, (rect.min.y - window.min.y) / t),
            pos2((rect.max.x - window.min.x) / t, (rect.max.y - window.min.y) / t),
        );
        let a = (s.noise.clamp(0.0, 1.0) * if pal.dark { 0.16 } else { 0.12 } * 255.0) as u8;
        painter.add(RectShape::filled(rect, corner, Color32::from_white_alpha(a)).with_texture(noise, uv));
    }
}

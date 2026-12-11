//! Design tokens: 8-pt spacing scale, colors, typography and egui style setup.

use crate::settings::{Settings, ThemeMode};
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Vec2,
};

/// 8-point grid. `HALF` is the only sub-step and is used sparingly (icon gaps, hairlines).
pub mod sp {
    pub const HALF: f32 = 4.0;
    pub const S1: f32 = 8.0;
    pub const S2: f32 = 16.0;
    pub const S3: f32 = 24.0;
    pub const S4: f32 = 32.0;
    pub const S5: f32 = 40.0;
    pub const S6: f32 = 48.0;

    pub const TOPBAR_H: f32 = 48.0;
    pub const STATUS_H: f32 = 32.0;
    pub const TAB_H: f32 = 32.0;
    pub const SIDEBAR_ROW_H: f32 = 32.0;
    pub const BUTTON: f32 = 32.0;
    pub const ICON: f32 = 16.0;
    pub const PREVIEW_W: f32 = 320.0;
    pub const PREVIEW_MIN: f32 = 240.0;
    pub const PREVIEW_MAX: f32 = 960.0;
    pub const RESIZE_EDGE: f32 = 6.0;

    pub const R_SM: u8 = 4;
    pub const R_MD: u8 = 8;
    pub const R_LG: u8 = 12;
    pub const R_XL: u8 = 16;
}

pub const SEMIBOLD: &str = "semibold";

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub translucent: bool,
    /// Whole-window base (painted under everything).
    pub window_bg: Color32,
    pub sidebar_bg: Color32,
    pub content_bg: Color32,
    pub content_border: Color32,
    /// Menus, dialogs, tooltips: always opaque for legibility.
    pub elevated: Color32,
    pub elevated_border: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub selection_muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub separator: Color32,
    pub input_bg: Color32,
    pub folder: Color32,
    pub danger: Color32,
    pub track: Color32,
    pub shadow: Color32,
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn system_prefers_dark() -> bool {
    // AppsUseLightTheme == 0 => dark.
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;
    let mut value: u32 = 1;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    ok.is_ok() && value == 0
}

impl Palette {
    pub fn from_settings(s: &Settings) -> Self {
        let dark = match s.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => system_prefers_dark(),
        };
        let translucent = s.backdrop.is_translucent();
        let o = if translucent { s.tint_opacity.clamp(0.0, 1.0) } else { 1.0 };
        let [ar, ag, ab] = s.accent.rgb();
        let accent = Color32::from_rgb(ar, ag, ab);
        // Folders follow the accent (slightly lifted on dark backgrounds so
        // they read as icons, not buttons), or stay the classic blue.
        let folder = match (s.folder_accent, dark) {
            (true, true) => mix(accent, Color32::WHITE, 0.28),
            (true, false) => accent,
            (false, true) => Color32::from_rgb(106, 176, 255),
            (false, false) => Color32::from_rgb(61, 139, 253),
        };

        if dark {
            Palette {
                dark,
                translucent,
                window_bg: if translucent { rgba(14, 14, 16, o * 0.55) } else { Color32::from_rgb(24, 24, 27) },
                sidebar_bg: Color32::TRANSPARENT,
                content_bg: if translucent { rgba(30, 30, 34, 0.35 + o * 0.6) } else { Color32::from_rgb(32, 32, 36) },
                content_border: rgba(255, 255, 255, 0.08),
                elevated: Color32::from_rgb(40, 40, 45),
                elevated_border: rgba(255, 255, 255, 0.10),
                hover: rgba(255, 255, 255, 0.06),
                pressed: rgba(255, 255, 255, 0.10),
                selection_muted: rgba(255, 255, 255, 0.11),
                accent,
                accent_soft: rgba(ar, ag, ab, 0.22),
                on_accent: Color32::WHITE,
                text: Color32::from_rgb(242, 242, 245),
                text_2: rgba(235, 235, 245, 0.62),
                text_3: rgba(235, 235, 245, 0.38),
                separator: rgba(255, 255, 255, 0.07),
                input_bg: rgba(255, 255, 255, 0.06),
                folder,
                danger: Color32::from_rgb(229, 72, 77),
                track: rgba(255, 255, 255, 0.10),
                shadow: rgba(0, 0, 0, 0.45),
            }
        } else {
            Palette {
                dark,
                translucent,
                window_bg: if translucent { rgba(243, 243, 246, o * 0.55) } else { Color32::from_rgb(240, 240, 243) },
                sidebar_bg: Color32::TRANSPARENT,
                content_bg: if translucent { rgba(255, 255, 255, 0.35 + o * 0.6) } else { Color32::WHITE },
                content_border: rgba(0, 0, 0, 0.08),
                elevated: Color32::WHITE,
                elevated_border: rgba(0, 0, 0, 0.10),
                hover: rgba(0, 0, 0, 0.045),
                pressed: rgba(0, 0, 0, 0.08),
                selection_muted: rgba(0, 0, 0, 0.08),
                accent,
                accent_soft: rgba(ar, ag, ab, 0.16),
                on_accent: Color32::WHITE,
                text: Color32::from_rgb(29, 29, 31),
                text_2: rgba(60, 60, 67, 0.72),
                text_3: rgba(60, 60, 67, 0.45),
                separator: rgba(0, 0, 0, 0.08),
                input_bg: rgba(0, 0, 0, 0.05),
                folder,
                danger: Color32::from_rgb(220, 50, 55),
                track: rgba(0, 0, 0, 0.08),
                shadow: rgba(0, 0, 0, 0.18),
            }
        }
    }

}

/// Typography scale derived from the user's base size.
#[derive(Clone, Copy)]
pub struct Type {
    pub base: f32,
}

impl Type {
    pub fn body(self) -> FontId {
        FontId::new(self.base, FontFamily::Proportional)
    }
    pub fn body_strong(self) -> FontId {
        FontId::new(self.base, FontFamily::Name(SEMIBOLD.into()))
    }
    pub fn small(self) -> FontId {
        FontId::new(self.base - 1.0, FontFamily::Proportional)
    }
    pub fn caption(self) -> FontId {
        FontId::new(self.base - 2.0, FontFamily::Proportional)
    }
    pub fn caption_strong(self) -> FontId {
        FontId::new(self.base - 2.0, FontFamily::Name(SEMIBOLD.into()))
    }
    pub fn title(self) -> FontId {
        FontId::new(self.base + 2.0, FontFamily::Name(SEMIBOLD.into()))
    }
    pub fn heading(self) -> FontId {
        FontId::new(self.base + 9.0, FontFamily::Name(SEMIBOLD.into()))
    }
    pub fn mono(self) -> FontId {
        FontId::new(self.base - 0.5, FontFamily::Monospace)
    }
}

pub fn apply_style(ctx: &egui::Context, pal: &Palette, s: &Settings) {
    let ty = Type { base: s.font_size };
    ctx.set_theme(if pal.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        let mut v = if pal.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = pal.elevated;
        v.window_stroke = Stroke::new(1.0, pal.elevated_border);
        v.window_corner_radius = CornerRadius::same(sp::R_LG);
        v.menu_corner_radius = CornerRadius::same(sp::R_MD);
        v.window_shadow = Shadow { offset: [0, 16], blur: 48, spread: 0, color: pal.shadow };
        v.popup_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: pal.shadow };
        v.extreme_bg_color = pal.input_bg;
        v.text_edit_bg_color = Some(pal.input_bg);
        v.faint_bg_color = pal.hover;
        v.override_text_color = None;
        v.hyperlink_color = pal.accent;
        v.selection.bg_fill = pal.accent.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, pal.text);
        v.text_cursor.stroke = Stroke::new(1.5, pal.accent);
        v.button_frame = true;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.slider_trailing_fill = true;

        let r = CornerRadius::same(sp::R_MD);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, pal.separator);
        w.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = pal.input_bg;
        w.inactive.weak_bg_fill = pal.input_bg;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = Stroke::new(1.0, pal.text);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = pal.pressed;
        w.hovered.weak_bg_fill = pal.pressed;
        w.hovered.bg_stroke = Stroke::NONE;
        w.hovered.fg_stroke = Stroke::new(1.0, pal.text);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = pal.accent;
        w.active.weak_bg_fill = pal.pressed;
        w.active.bg_stroke = Stroke::NONE;
        w.active.fg_stroke = Stroke::new(1.0, pal.text);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open = w.hovered;
        style.visuals = v;

        let spc = &mut style.spacing;
        spc.item_spacing = Vec2::new(sp::S1, sp::S1);
        spc.button_padding = Vec2::new(sp::S1, sp::HALF);
        spc.interact_size = Vec2::new(sp::S4, sp::S3);
        spc.menu_margin = Margin::same(sp::HALF as i8);
        spc.window_margin = Margin::same(sp::S2 as i8);
        spc.menu_width = 240.0;
        spc.slider_width = 200.0;
        spc.slider_rail_height = 4.0;
        spc.icon_width = sp::S2;
        spc.icon_spacing = sp::S1;
        spc.scroll = egui::style::ScrollStyle::floating();
        spc.scroll.bar_width = 8.0;
        spc.scroll.floating_width = 4.0;

        style.text_styles = [
            (TextStyle::Body, ty.body()),
            (TextStyle::Button, ty.body()),
            (TextStyle::Small, ty.small()),
            (TextStyle::Monospace, ty.mono()),
            (TextStyle::Heading, ty.title()),
        ]
        .into();
        style.interaction.selectable_labels = false;
        style.animation_time = 0.12;
    });
}

//! Custom-painted widgets so every control follows the same 8-pt geometry.

use crate::icons::{self, Ico, Icon};
use crate::theme::{Palette, Type, sp};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Galley, Id, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    TextFormat, Ui, Vec2, pos2, text::LayoutJob, vec2,
};
use std::sync::Arc;

pub fn cr(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

/// Single-line text truncated with "…" to `max_w`.
pub fn galley_trunc(painter: &Painter, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(8.0));
    painter.layout_job(job)
}

/// Paint truncated text vertically centered at `left_center`.
pub fn text_left(painter: &Painter, left_center: Pos2, text: &str, font: FontId, color: Color32, max_w: f32) -> Rect {
    let g = galley_trunc(painter, text, font, color, max_w);
    let pos = pos2(left_center.x, left_center.y - g.size().y / 2.0);
    let r = Rect::from_min_size(pos, g.size());
    painter.galley(pos, g, color);
    r
}

pub fn text_right(painter: &Painter, right_center: Pos2, text: &str, font: FontId, color: Color32) -> Rect {
    painter.text(right_center, Align2::RIGHT_CENTER, text, font, color)
}

fn hover_fill(resp: &Response, pal: &Palette) -> Color32 {
    if resp.is_pointer_button_down_on() {
        pal.pressed
    } else if resp.hovered() {
        pal.hover
    } else {
        Color32::TRANSPARENT
    }
}

/// 32×32 square button with a 16 px icon.
pub fn icon_button(ui: &mut Ui, pal: &Palette, icon: impl Into<Ico>, tip: &str, active: bool) -> Response {
    icon_button_sized(ui, pal, icon, tip, active, true)
}

pub fn icon_button_sized(ui: &mut Ui, pal: &Palette, icon: impl Into<Ico>, tip: &str, active: bool, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(sp::BUTTON), sense);
    let fill = if active { pal.accent_soft } else if enabled { hover_fill(&resp, pal) } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    let color = if !enabled {
        pal.text_3
    } else if active {
        pal.accent
    } else if resp.hovered() {
        pal.text
    } else {
        pal.text_2
    };
    icons::paint_centered(ui.painter(), icon, rect, sp::ICON, color);
    if !tip.is_empty() { resp.on_hover_text(tip) } else { resp }
}

#[derive(Clone, Copy, PartialEq)]
pub enum WinButton {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Window controls in our own style: rounded 32×32, close turns red.
pub fn window_button(ui: &mut Ui, pal: &Palette, kind: WinButton) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(sp::BUTTON), Sense::click());
    let close = kind == WinButton::Close;
    let fill = if close && resp.hovered() {
        if resp.is_pointer_button_down_on() { pal.danger.gamma_multiply(0.8) } else { pal.danger }
    } else {
        hover_fill(&resp, pal)
    };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    let color = if close && resp.hovered() { Color32::WHITE } else if resp.hovered() { pal.text } else { pal.text_2 };
    match kind {
        WinButton::Minimize => icons::paint_centered(ui.painter(), Icon::Minus, rect, sp::ICON, color),
        WinButton::Close => icons::paint_centered(ui.painter(), Icon::X, rect, sp::ICON, color),
        WinButton::Restore => icons::paint_centered(ui.painter(), Icon::Copy3, rect, 14.0, color),
        WinButton::Maximize => {
            // A plain rounded square drawn with the icon set's 1.5 px stroke.
            let r = icons::snap(Rect::from_center_size(rect.center(), Vec2::splat(11.0)), ui.ctx().pixels_per_point());
            ui.painter().rect_stroke(r, cr(3), Stroke::new(1.5, color), StrokeKind::Middle);
        }
    }
    let tip = match kind {
        WinButton::Minimize => "Minimizar",
        WinButton::Maximize => "Maximizar",
        WinButton::Restore => "Restaurar",
        WinButton::Close => "Fechar",
    };
    resp.on_hover_text(tip)
}

/// Icon segmented control: 32 px tall track, 24 px segments.
pub fn segmented_icons(ui: &mut Ui, pal: &Palette, items: &[(Icon, &str)], selected: usize) -> Option<usize> {
    let seg = vec2(sp::S4, sp::S3);
    let size = vec2(items.len() as f32 * seg.x + sp::HALF * 2.0, sp::S4);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, cr(sp::R_MD), pal.input_bg);
    let mut out = None;
    for (i, (icon, tip)) in items.iter().enumerate() {
        let r = Rect::from_min_size(pos2(rect.min.x + sp::HALF + i as f32 * seg.x, rect.min.y + sp::HALF), seg);
        let resp = ui.interact(r, ui.scope_id().with(("seg", i, *tip)), Sense::click()).on_hover_text(*tip);
        let on = i == selected;
        if on {
            let fill = if pal.dark { Color32::from_white_alpha(28) } else { Color32::WHITE };
            ui.painter().rect_filled(r, cr(sp::R_SM + 2), fill);
            if !pal.dark {
                ui.painter().rect_stroke(r, cr(sp::R_SM + 2), Stroke::new(1.0, pal.separator), StrokeKind::Inside);
            }
        } else if resp.hovered() {
            ui.painter().rect_filled(r, cr(sp::R_SM + 2), pal.hover);
        }
        let color = if on { pal.text } else { pal.text_2 };
        icons::paint_centered(ui.painter(), *icon, r, sp::ICON, color);
        if resp.clicked() {
            out = Some(i);
        }
    }
    out
}

/// Text segmented control (settings).
pub fn segmented_text(ui: &mut Ui, pal: &Palette, ty: Type, items: &[&str], selected: usize) -> Option<usize> {
    let font = ty.small();
    let widths: Vec<f32> = items
        .iter()
        .map(|t| (ui.painter().layout_no_wrap(t.to_string(), font.clone(), pal.text).size().x + sp::S3).max(sp::S6 + sp::S2))
        .map(crate::util::snap8)
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + sp::HALF * 2.0;
    let (rect, _) = ui.allocate_exact_size(vec2(total, sp::S4), Sense::hover());
    ui.painter().rect_filled(rect, cr(sp::R_MD), pal.input_bg);
    let mut x = rect.min.x + sp::HALF;
    let mut out = None;
    for (i, t) in items.iter().enumerate() {
        let r = Rect::from_min_size(pos2(x, rect.min.y + sp::HALF), vec2(widths[i], sp::S3));
        x += widths[i];
        let resp = ui.interact(r, ui.scope_id().with(("segt", i, *t)), Sense::click());
        let on = i == selected;
        if on {
            let fill = if pal.dark { Color32::from_white_alpha(28) } else { Color32::WHITE };
            ui.painter().rect_filled(r, cr(6), fill);
            if !pal.dark {
                ui.painter().rect_stroke(r, cr(6), Stroke::new(1.0, pal.separator), StrokeKind::Inside);
            }
        } else if resp.hovered() {
            ui.painter().rect_filled(r, cr(6), pal.hover);
        }
        ui.painter().text(r.center(), Align2::CENTER_CENTER, *t, font.clone(), if on { pal.text } else { pal.text_2 });
        if resp.clicked() {
            out = Some(i);
        }
    }
    out
}

/// 40×24 switch.
pub fn toggle(ui: &mut Ui, pal: &Palette, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(sp::S5, sp::S3), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let off_bg = if pal.dark { Color32::from_white_alpha(40) } else { Color32::from_black_alpha(40) };
    let bg = lerp_color(off_bg, pal.accent, t);
    ui.painter().rect_filled(rect, cr(12), bg);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    resp
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// Context-menu row: 32 px tall, icon + label + optional shortcut.
pub fn menu_item(ui: &mut Ui, pal: &Palette, ty: Type, icon: Option<Ico>, label: &str, shortcut: &str, danger: bool) -> Response {
    let resp = menu_row(ui, pal, ty, icon, label, shortcut, danger);
    if resp.clicked() {
        ui.close();
    }
    resp
}

/// A submenu trigger must stay open when clicked.
pub fn submenu_trigger(ui: &mut Ui, pal: &Palette, ty: Type, icon: Icon, label: &str) -> Response {
    let resp = menu_row(ui, pal, ty, Some(icon.into()), label, "", false);
    let arrow = Rect::from_center_size(resp.rect.right_center() - vec2(sp::S2, 0.0), Vec2::splat(12.0));
    icons::paint(ui.painter(), Icon::AngleRight, arrow, pal.text_2);
    resp
}

fn menu_row(ui: &mut Ui, pal: &Palette, ty: Type, icon: Option<Ico>, label: &str, shortcut: &str, danger: bool) -> Response {
    let w = ui.available_width().min(MENU_W);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::click());
    if resp.hovered() {
        let fill = if danger { pal.danger.gamma_multiply(0.18) } else { pal.hover };
        ui.painter().rect_filled(rect, cr(sp::R_SM + 2), fill);
    }
    let color = if danger { pal.danger } else { pal.text };
    let mut x = rect.min.x + sp::S1;
    if let Some(ic) = icon {
        let ir = Rect::from_min_size(pos2(x, rect.center().y - 8.0), Vec2::splat(sp::ICON));
        icons::paint(ui.painter(), ic, ir, if danger { pal.danger } else { pal.text_2 });
    }
    x += sp::ICON + sp::S1;
    let sw = if shortcut.is_empty() {
        0.0
    } else {
        text_right(ui.painter(), pos2(rect.max.x - sp::S1, rect.center().y), shortcut, ty.caption(), pal.text_3).width() + sp::S2
    };
    text_left(ui.painter(), pos2(x, rect.center().y), label, ty.body(), color, rect.max.x - x - sw - sp::S1);
    resp
}

pub fn menu_separator(ui: &mut Ui, pal: &Palette) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, sp::S1 + 1.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    ui.painter().line_segment([pos2(rect.min.x + sp::S1, y), pos2(rect.max.x - sp::S1, y)], Stroke::new(1.0, pal.separator));
}

pub fn menu_header(ui: &mut Ui, pal: &Palette, ty: Type, label: &str) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, sp::S3), Sense::hover());
    text_left(ui.painter(), pos2(rect.min.x + sp::S1, rect.center().y), label, ty.caption_strong(), pal.text_3, w);
}

/// Menu row with a check mark on the right.
pub fn menu_check(ui: &mut Ui, pal: &Palette, ty: Type, label: &str, checked: bool) -> Response {
    menu_check_indented(ui, pal, ty, label, checked, 0.0)
}

/// A check item nested under the one above it.
pub fn menu_check_indented(ui: &mut Ui, pal: &Palette, ty: Type, label: &str, checked: bool, indent: f32) -> Response {
    let w = ui.available_width().min(MENU_W);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, cr(sp::R_SM + 2), pal.hover);
    }
    let x0 = rect.min.x + indent;
    let x = x0 + sp::S1 + sp::ICON + sp::S1;
    if checked {
        let ir = Rect::from_min_size(pos2(x0 + sp::S1, rect.center().y - 8.0), Vec2::splat(sp::ICON));
        icons::paint(ui.painter(), Icon::Check, ir, pal.accent);
    }
    text_left(ui.painter(), pos2(x, rect.center().y), label, ty.body(), pal.text, rect.max.x - x - sp::S1);
    resp
}

/// Menu items fill the available width, so pin the menu to a fixed width
/// (otherwise egui's popup hands them far more room than they need).
pub const MENU_W: f32 = 240.0;

pub fn prepare_menu(ui: &mut Ui) {
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    ui.set_width(MENU_W);
}

/// Plain button with an icon before the label; `danger` tints both red.
pub fn icon_text_button(ui: &mut Ui, pal: &Palette, ty: Type, icon: impl Into<Ico>, label: &str, danger: bool) -> Response {
    let font = ty.body_strong();
    let tw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x;
    let w = crate::util::snap8(tw + sp::ICON + sp::S1 + sp::S2 * 2.0 - 4.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::click());
    let fill = if resp.is_pointer_button_down_on() || resp.hovered() { pal.pressed } else { pal.input_bg };
    let fg = if danger { pal.danger } else { pal.text };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    let x0 = rect.center().x - (tw + sp::ICON + sp::S1) / 2.0;
    let ir = Rect::from_min_size(pos2(x0, rect.center().y - sp::ICON / 2.0), vec2(sp::ICON, sp::ICON));
    crate::icons::paint(ui.painter(), icon, ir, if danger { pal.danger } else { pal.text_2 });
    ui.painter().text(pos2(ir.max.x + sp::S1, rect.center().y), Align2::LEFT_CENTER, label, font, fg);
    resp
}

/// Filled (accent) or plain button, 32 px tall.
pub fn button(ui: &mut Ui, pal: &Palette, ty: Type, label: &str, primary: bool, danger: bool) -> Response {
    let font = ty.body_strong();
    let tw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x;
    let w = crate::util::snap8(tw + sp::S2 * 2.0).max(sp::S6 + sp::S4);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::click());
    let (fill, fg) = if primary {
        let base = if danger { pal.danger } else { pal.accent };
        let f = if resp.is_pointer_button_down_on() { base.gamma_multiply(0.85) } else if resp.hovered() { base.gamma_multiply(0.92) } else { base };
        (f, Color32::WHITE)
    } else {
        let f = if resp.is_pointer_button_down_on() { pal.pressed } else if resp.hovered() { pal.pressed } else { pal.input_bg };
        (f, pal.text)
    };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    resp
}

/// Small pill button used in lists ("Mover para Lixeira").
pub fn pill_button(ui: &mut Ui, pal: &Palette, ty: Type, label: &str) -> Response {
    let font = ty.small();
    let tw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x;
    let w = crate::util::snap8(tw + sp::S2 + sp::S1);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S3), Sense::click());
    let fill = if resp.hovered() { pal.pressed } else { pal.input_bg };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, pal.text);
    resp
}

/// Rounded search field with an icon; returns the TextEdit response.
pub fn search_field(ui: &mut Ui, pal: &Palette, ty: Type, id: Id, text: &mut String, hint: &str, shortcut: &str, width: f32) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, sp::S4), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect_filled(rect, cr(sp::R_MD), pal.input_bg);
    if focused {
        ui.painter().rect_stroke(rect, cr(sp::R_MD), Stroke::new(1.0, pal.accent.gamma_multiply(0.8)), StrokeKind::Inside);
    }
    let ir = Rect::from_min_size(pos2(rect.min.x + sp::S1, rect.center().y - 8.0), Vec2::splat(sp::ICON));
    icons::paint(ui.painter(), Icon::SearchNormal, ir, pal.text_2);
    let right_pad = if text.is_empty() && !shortcut.is_empty() {
        text_right(ui.painter(), pos2(rect.max.x - sp::S1, rect.center().y), shortcut, ty.caption(), pal.text_3).width() + sp::S1
    } else {
        sp::S1
    };
    let edit_rect = Rect::from_min_max(pos2(ir.max.x + sp::S1, rect.min.y), pos2(rect.max.x - right_pad, rect.max.y));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(edit_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let edit = egui::TextEdit::singleline(text)
        .id(id)
        .frame(egui::Frame::NONE)
        .hint_text(egui::RichText::new(hint).color(pal.text_3))
        .font(ty.body())
        .text_color(pal.text)
        .margin(egui::Margin::ZERO)
        .desired_width(edit_rect.width());
    child.add(edit)
}

/// Thin capacity bar.
pub fn usage_bar(painter: &Painter, rect: Rect, frac: f32, pal: &Palette, warn: bool) {
    painter.rect_filled(rect, cr(2), pal.track);
    let w = (rect.width() * frac.clamp(0.0, 1.0)).max(2.0);
    let fill = if warn { pal.danger } else { pal.text_2 };
    painter.rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), cr(2), fill);
}

/// A row in a settings page: label (+ description) on the left, control on the right.
pub fn setting_row(ui: &mut Ui, pal: &Palette, ty: Type, label: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    let h = if desc.is_empty() { sp::S5 } else { sp::S6 + sp::S1 };
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    // Lay out the control first so the labels can truncate before it.
    let ctrl_rect = Rect::from_min_max(pos2(rect.min.x + w * 0.3, rect.min.y), rect.max);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(ctrl_rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
    control(&mut child);
    let text_w = (child.min_rect().min.x - rect.min.x - sp::S2).max(sp::S6);
    let p = ui.painter();
    if desc.is_empty() {
        text_left(p, pos2(rect.min.x, rect.center().y), label, ty.body(), pal.text, text_w);
    } else {
        text_left(p, pos2(rect.min.x, rect.center().y - 9.0), label, ty.body(), pal.text, text_w);
        text_left(p, pos2(rect.min.x, rect.center().y + 10.0), desc, ty.caption(), pal.text_3, text_w);
    }
}

pub fn hairline(painter: &Painter, a: Pos2, b: Pos2, color: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp + 0.5 / ppp;
    let (a, b) = if (a.y - b.y).abs() < 0.01 { (pos2(a.x, snap(a.y)), pos2(b.x, snap(b.y))) } else { (pos2(snap(a.x), a.y), pos2(snap(b.x), b.y)) };
    painter.line_segment([a, b], Stroke::new(1.0 / ppp, color));
}

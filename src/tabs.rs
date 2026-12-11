//! Tab strip and the (optionally split) pane area.

use crate::app::{Action, App, Location};
use crate::icons::{self, Icon};
use crate::theme::sp;
use crate::widgets::{self, cr};
use eframe::egui::{self, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

impl App {
    /// The content area: one pane, or two side by side when the tab is split.
    pub fn panes(&mut self, ui: &mut Ui, rect: Rect) {
        let t = self.active_tab;
        if self.tabs[t].panes.len() < 2 {
            self.content(ui, rect, false);
            return;
        }
        let a = self.tabs[t].active;
        let other = 1 - a;
        let w = ((rect.width() - sp::S1) / 2.0).floor();
        let rects = [Rect::from_min_size(rect.min, vec2(w, rect.height())), Rect::from_min_max(pos2(rect.max.x - w, rect.min.y), rect.max)];

        // Draw the unfocused pane with its state swapped in. Anything it asks
        // for (clicks, menus) focuses it and runs against it afterwards.
        std::mem::swap(&mut self.p, &mut self.tabs[t].panes[other]);
        self.drawing_inactive = true;
        let before = std::mem::take(&mut self.actions);
        self.content(ui, rects[other], true);
        let acts = std::mem::replace(&mut self.actions, before);
        self.drawing_inactive = false;
        std::mem::swap(&mut self.p, &mut self.tabs[t].panes[other]);

        self.content(ui, rects[a], true);

        let pressed = ui.input(|i| {
            (i.pointer.any_pressed() || i.pointer.button_pressed(egui::PointerButton::Secondary))
                && i.pointer.interact_pos().is_some_and(|p| rects[other].contains(p))
        });
        if pressed || !acts.is_empty() {
            self.focus_pane(other);
            self.actions.extend(acts);
        }
    }

    pub fn tab_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let n = self.tabs.len();
        let plus = Rect::from_min_size(pos2(rect.max.x - sp::BUTTON, rect.min.y), vec2(sp::BUTTON, sp::TAB_H));
        let strip = Rect::from_min_max(rect.min, pos2(plus.min.x - sp::HALF, rect.max.y));
        let tw = (strip.width() / n as f32).clamp(sp::S6 + sp::S4, 240.0).floor();
        let painter = ui.painter().with_clip_rect(strip);

        // Empty strip: double-click opens a tab.
        let bg = ui.interact(strip, egui::Id::unique("tabs-bg"), Sense::click());
        if bg.double_clicked() {
            self.actions.push(Action::NewTab(Location::Dir(self.current_dir().unwrap_or_else(|| self.places.home.clone()))));
        }

        for i in 0..n {
            let r = Rect::from_min_size(pos2(strip.min.x + i as f32 * tw, strip.min.y), vec2(tw - sp::HALF, sp::TAB_H));
            if r.min.x > strip.max.x {
                break;
            }
            let uid = self.tabs[i].uid;
            let resp = ui.interact(r.intersect(strip), egui::Id::unique(("tab", uid)), Sense::click_and_drag());
            let active = i == self.active_tab;
            let hovered = resp.hovered() || resp.dragged();
            let fill = if active {
                pal.content_bg
            } else if hovered {
                pal.hover
            } else {
                Color32::TRANSPARENT
            };
            painter.rect_filled(r, cr(sp::R_MD), fill);
            if active {
                painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, pal.content_border), StrokeKind::Inside);
            }

            let (title, loc) = self.tab_title(i);
            let (icon, color) = match &loc {
                Location::Dir(_) => (Icon::FolderFilled, pal.folder),
                Location::Overview => (Icon::ChartSquare, pal.text_2),
                Location::Recents => (Icon::Clock, pal.text_2),
                Location::RecycleBin => (Icon::Trash2, pal.text_2),
                Location::Search { .. } => (Icon::SearchNormal, pal.text_2),
            };
            let ir = Rect::from_min_size(pos2(r.min.x + sp::S1 + sp::HALF, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
            icons::paint(&painter, icon, ir, color);
            let split = self.tabs[i].panes.len() == 2;
            let show_close = (hovered || active) && tw > sp::S6 * 2.0;
            let mut right = r.max.x - sp::S1;
            if show_close {
                right -= sp::S3;
            }
            if split {
                let sr = Rect::from_min_size(pos2(right - 12.0, r.center().y - 6.0), vec2(12.0, 12.0));
                icons::paint(&painter, Icon::RowHorizontal, sr, pal.text_3);
                right -= 12.0 + sp::HALF;
            }
            let tx = ir.max.x + sp::S1;
            let tcolor = if active { pal.text } else { pal.text_2 };
            widgets::text_left(&painter, pos2(tx, r.center().y), &title, ty.body(), tcolor, (right - tx).max(0.0));

            let mut close_clicked = false;
            if show_close {
                let xr = Rect::from_center_size(pos2(r.max.x - sp::S1 - sp::S1 - 2.0, r.center().y), vec2(sp::S3 - 4.0, sp::S3 - 4.0));
                let xresp = ui.interact(xr, egui::Id::unique(("tab-x", uid)), Sense::click()).on_hover_text("Fechar aba (Ctrl+W)");
                if xresp.hovered() {
                    painter.rect_filled(xr, cr(sp::R_SM), pal.hover);
                }
                icons::paint_centered(&painter, Icon::X, xr, 12.0, if xresp.hovered() { pal.text } else { pal.text_3 });
                close_clicked = xresp.clicked();
            }

            if close_clicked || resp.middle_clicked() {
                self.actions.push(Action::CloseTab(i));
            } else if resp.clicked() || resp.drag_started() {
                self.actions.push(Action::SwitchTab(i));
            }
            if resp.dragged() {
                if let Some(p) = ui.ctx().pointer_interact_pos() {
                    let to = (((p.x - strip.min.x) / tw).floor().max(0.0) as usize).min(n - 1);
                    if to != i {
                        self.actions.push(Action::MoveTab { from: i, to });
                    }
                }
            }
            let mut acts = Vec::new();
            let here = loc.clone();
            resp.context_menu(|ui| {
                widgets::prepare_menu(ui);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Plus.into()), "Nova aba", "Ctrl+T", false).clicked() {
                    acts.push(Action::NewTab(here.clone()));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Copy.into()), "Duplicar aba", "", false).clicked() {
                    acts.push(Action::NewTab(here.clone()));
                }
                widgets::menu_separator(ui, &pal);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::X.into()), "Fechar aba", "Ctrl+W", false).clicked() {
                    acts.push(Action::CloseTab(i));
                }
                if n > 1 && widgets::menu_item(ui, &pal, ty, None, "Fechar outras abas", "", false).clicked() {
                    // Close from the right so indices stay valid; the kept tab
                    // shifts left as earlier ones go.
                    for j in (0..n).rev().filter(|&j| j != i) {
                        acts.push(Action::CloseTab(j));
                    }
                }
            });
            if !acts.is_empty() {
                // Menu actions apply to this tab, so focus it first.
                if !matches!(acts[0], Action::CloseTab(_)) {
                    self.actions.push(Action::SwitchTab(i));
                }
                self.actions.extend(acts);
            }
        }

        let mut pui = crate::app::child(ui, plus);
        if widgets::icon_button(&mut pui, &pal, Icon::Plus, "Nova aba (Ctrl+T)", false).clicked() {
            self.actions.push(Action::NewTab(Location::Dir(self.current_dir().unwrap_or_else(|| self.places.home.clone()))));
        }
    }
}

//! Left sidebar: search, places, favorites, drives.

use crate::app::{Action, App, Location};
use crate::icons::{self, Ico, Icon};
use crate::shell::DriveKind;
use crate::theme::sp;
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, CursorIcon, Id, Key, Rect, Sense, Stroke, StrokeKind, Ui, ViewportCommand, pos2, vec2};
use std::path::PathBuf;

struct Place {
    icon: Ico,
    label: String,
    loc: Location,
    removable: bool,
}

impl App {
    pub fn sidebar(&mut self, ui: &mut Ui, rect: Rect) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let ctx = ui.ctx().clone();
        ui.painter().rect_filled(rect, 0, pal.sidebar_bg);

        // Header: drag area + app mark + collapse button.
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), sp::TOPBAR_H));
        let drag = ui.interact(header, Id::unique("sidebar-drag"), Sense::click_and_drag());
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!max));
        }
        let logo = Rect::from_min_size(pos2(rect.min.x + sp::S2, header.center().y - 10.0), vec2(20.0, 20.0));
        ui.painter().image(icons::app_texture(&ctx), logo, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
        ui.painter().text(pos2(logo.max.x + sp::S1, header.center().y), Align2::LEFT_CENTER, "NeXFiles", ty.body_strong(), pal.text);
        let toggle = Rect::from_min_size(pos2(rect.max.x - sp::S1 - sp::BUTTON, header.min.y + sp::S1), vec2(sp::BUTTON, sp::BUTTON));
        let mut tui = crate::app::child(ui, toggle);
        if widgets::icon_button(&mut tui, &pal, Icon::SidebarLeft, "Ocultar barra lateral", false).clicked() {
            self.settings.show_sidebar = false;
        }

        // Search
        let search_rect = Rect::from_min_size(pos2(rect.min.x + sp::S1, header.max.y), vec2(rect.width() - sp::S2, sp::S4));
        let mut sui = crate::app::child(ui, search_rect);
        let id = self.search_id;
        let resp = widgets::search_field(&mut sui, &pal, ty, id, &mut self.p.search_text, "Buscar", "Ctrl F", search_rect.width());
        if resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) && !self.p.search_text.trim().is_empty() {
            let q = self.p.search_text.trim().to_string();
            self.start_search(q);
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.p.search_text.clear();
        }
        if !self.p.search_text.trim().is_empty() && resp.has_focus() {
            ui.painter().text(
                pos2(search_rect.min.x + sp::S1, search_rect.max.y + sp::S1 + 6.0),
                Align2::LEFT_CENTER,
                "Enter: buscar em subpastas",
                ty.caption(),
                pal.text_3,
            );
        }

        // Footer
        let footer = Rect::from_min_max(pos2(rect.min.x, rect.max.y - sp::S6), rect.max);
        let list = Rect::from_min_max(pos2(rect.min.x, search_rect.max.y + sp::S2), pos2(rect.max.x, footer.min.y));
        let mut lui = crate::app::child(ui, list);
        lui.set_clip_rect(list);
        egui::ScrollArea::vertical().id_salt("sidebar").auto_shrink([false, false]).show(&mut lui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            self.sidebar_items(ui);
        });

        let mut fui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(footer.shrink2(vec2(sp::S1, sp::S1)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        fui.spacing_mut().item_spacing.x = sp::HALF;
        let (rb_size, rb_items) = *self.recycle.lock().unwrap();
        let tip = if rb_items == 0 {
            "Lixeira (vazia)".to_string()
        } else {
            format!("Lixeira · {} · {}", util::format_count(rb_items as usize, "item", "itens"), util::format_size(rb_size))
        };
        let trash = widgets::icon_button(&mut fui, &pal, Icon::Trash2, &tip, self.p.loc == Location::RecycleBin);
        if rb_items > 0 {
            // Count badge on the icon's top-right corner.
            let label = if rb_items > 99 { "99+".to_string() } else { rb_items.to_string() };
            let font = egui::FontId::new(9.0, egui::FontFamily::Name(crate::theme::SEMIBOLD.into()));
            let g = ui.painter().layout_no_wrap(label, font, egui::Color32::WHITE);
            let h = 14.0;
            let w = (g.size().x + 8.0).max(h);
            let center = pos2(trash.rect.center().x + 7.0, trash.rect.center().y - 7.0);
            let badge = Rect::from_center_size(center, vec2(w, h));
            // Ring in the sidebar colour separates the badge from the icon.
            ui.painter().rect_filled(badge.expand(1.5), cr(9), pal.elevated);
            ui.painter().rect_filled(badge, cr(7), pal.accent);
            ui.painter().galley(badge.center() - g.size() / 2.0, g, egui::Color32::WHITE);
        }
        if trash.clicked() {
            self.actions.push(Action::OpenRecycleBin);
        }
        let mut acts = Vec::new();
        trash.context_menu(|ui| {
            widgets::prepare_menu(ui);
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Trash2.into()), "Abrir Lixeira", "", false).clicked() {
                acts.push(Action::OpenRecycleBin);
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Export.into()), "Abrir no Explorador", "", false).clicked() {
                crate::shell::open_recycle_bin();
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_item(ui, &pal, ty, Some(Icon::X.into()), "Esvaziar Lixeira…", "", true).clicked() {
                acts.push(Action::AskEmptyRecycleBin);
            }
        });
        self.actions.extend(acts);
        let lan_on = self.lan.running();
        let lan = widgets::icon_button(&mut fui, &pal, Icon::Airdrop, "Transferência local", lan_on || self.lan_open);
        if lan_on {
            // Small dot: visible on the network.
            ui.painter().circle_filled(pos2(lan.rect.max.x - 7.0, lan.rect.min.y + 7.0), 3.0, pal.accent);
        }
        if lan.clicked() {
            self.actions.push(Action::OpenLan);
        }
        if widgets::icon_button(&mut fui, &pal, Icon::HardDrive, "Gerenciador de partições", self.disk_open).clicked() {
            self.actions.push(Action::OpenDisks);
        }
        fui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, &pal, Icon::Setting2, "Configurações (Ctrl+,)", self.settings_open).clicked() {
                self.actions.push(Action::OpenSettings);
            }
            if widgets::icon_button(ui, &pal, Icon::Refresh, "Atualizar (F5)", false).clicked() {
                self.actions.push(Action::Refresh);
            }
        });

        // Resize handle on the right edge.
        let handle = Rect::from_min_max(pos2(rect.max.x - 3.0, header.max.y), pos2(rect.max.x + 3.0, rect.max.y));
        let hr = ui.interact(handle, Id::unique("sidebar-resize"), Sense::drag());
        if hr.hovered() || hr.dragged() {
            ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if hr.dragged() {
            self.settings.sidebar_width = (self.settings.sidebar_width + hr.drag_delta().x).clamp(184.0, 360.0);
        }
        if hr.drag_stopped() {
            self.settings.sidebar_width = util::snap8(self.settings.sidebar_width);
        }
    }

    fn sidebar_items(&mut self, ui: &mut Ui) {
        let kf = self.places.clone();
        let top = vec![
            Place { icon: Icon::ChartSquare.into(), label: "Visão geral".into(), loc: Location::Overview, removable: false },
            Place { icon: Icon::Clock.into(), label: "Recentes".into(), loc: Location::Recents, removable: false },
        ];
        for p in &top {
            self.place_row(ui, p);
        }
        ui.add_space(sp::S1);

        let mut favs: Vec<Place> = vec![Place {
            icon: Icon::Home.into(),
            label: util::display_name(&kf.home),
            loc: Location::Dir(kf.home.clone()),
            removable: false,
        }];
        let known: [(Option<PathBuf>, Icon, &str); 6] = [
            (kf.desktop.clone(), Icon::Monitor, "Área de Trabalho"),
            (kf.documents.clone(), Icon::DocumentText, "Documentos"),
            (kf.downloads.clone(), Icon::Download, "Downloads"),
            (kf.pictures.clone(), Icon::Gallery, "Imagens"),
            (kf.music.clone(), Icon::Music, "Músicas"),
            (kf.videos.clone(), Icon::Video, "Vídeos"),
        ];
        for (p, icon, label) in known {
            if let Some(p) = p {
                favs.push(Place { icon: icon.into(), label: label.into(), loc: Location::Dir(p), removable: false });
            }
        }
        self.pinned_section(ui);

        if self.section(ui, "Favoritos") {
            for p in &favs {
                self.place_row(ui, p);
            }
        }
        ui.add_space(sp::S1);

        if self.section(ui, "Locais") {
            let drives = self.drives.lock().unwrap().clone();
            for d in drives {
                let icon = match d.kind {
                    DriveKind::Removable => Icon::FlashDrive,
                    DriveKind::Network => Icon::Server,
                    DriveKind::Optical => Icon::Database,
                    _ => Icon::HardDrive,
                };
                self.drive_row(ui, icon, &d);
            }
            if let Some(od) = &kf.onedrive {
                let p = Place { icon: Icon::Cloud.into(), label: "OneDrive".into(), loc: Location::Dir(od.clone()), removable: false };
                self.place_row(ui, &p);
            }
        }
        ui.add_space(sp::S2);
    }

    /// "Fixados": folders the user pinned. Rows reorder by dragging; folders
    /// dragged from the file views are pinned when dropped on the section.
    fn pinned_section(&mut self, ui: &mut Ui) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let pins = self.settings.favorites.clone();
        let dragging_dirs = self.drag.active && self.drag.paths.iter().any(|p| p.is_dir() && !pins.contains(p));
        if pins.is_empty() && !dragging_dirs {
            return;
        }
        let top = ui.cursor().min.y;
        let open = self.section(ui, "Fixados");
        let header = Rect::from_min_max(pos2(ui.max_rect().min.x, top), pos2(ui.max_rect().max.x, ui.cursor().min.y));
        let mut rows: Vec<Rect> = Vec::new();
        let mut reorder: Option<(usize, f32)> = None;
        if open {
            for (i, path) in pins.iter().enumerate() {
                let p = Place { icon: self.pin_icon(path).into(), label: util::display_name(path), loc: Location::Dir(path.clone()), removable: true };
                let (rect, resp) = self.place_row_ex(ui, &p, true);
                rows.push(rect);
                if resp.dragged() {
                    if let Some(pos) = ui.ctx().pointer_interact_pos() {
                        reorder = Some((i, pos.y));
                    }
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                if resp.drag_stopped() {
                    if let Some(pos) = ui.ctx().pointer_interact_pos() {
                        let to = rows_insert_index(&self.pin_rows, pos.y);
                        self.actions.push(Action::MovePin { from: i, to });
                    }
                }
            }
        }
        // Drop zone shown while dragging folders that aren't pinned yet.
        if dragging_dirs {
            let w = ui.available_width();
            let (outer, _) = ui.allocate_exact_size(vec2(w, sp::SIDEBAR_ROW_H), Sense::hover());
            let r = outer.shrink2(vec2(sp::S1, 2.0));
            let hot = ui.rect_contains_pointer(r) || ui.rect_contains_pointer(header);
            if hot {
                self.drag.pin = true;
            }
            ui.painter().rect_filled(r, cr(sp::R_MD), if hot { pal.accent.gamma_multiply(0.16) } else { egui::Color32::TRANSPARENT });
            ui.painter().rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, if hot { pal.accent } else { pal.separator }), StrokeKind::Inside);
            let ir = Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
            icons::paint(ui.painter(), Icon::Pin, ir, if hot { pal.accent } else { pal.text_3 });
            widgets::text_left(ui.painter(), pos2(ir.max.x + sp::S1, r.center().y), "Solte para fixar", ty.body(), if hot { pal.text } else { pal.text_3 }, r.max.x - ir.max.x - sp::S2);
        }
        // Insertion marker while reordering.
        if let Some((from, y)) = reorder {
            let to = rows_insert_index(&rows, y);
            if to != from && to != from + 1 && !rows.is_empty() {
                let ly = if to < rows.len() { rows[to].min.y } else { rows[rows.len() - 1].max.y };
                let (x0, x1) = (rows[0].min.x + sp::S1, rows[0].max.x - sp::S1);
                ui.painter().line_segment([pos2(x0, ly), pos2(x1, ly)], Stroke::new(2.0, pal.accent));
            }
        }
        self.pin_rows = rows;
        ui.add_space(sp::S1);
    }

    /// Collapsible section header; returns whether it's expanded.
    fn section(&mut self, ui: &mut Ui, title: &str) -> bool {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let id = Id::unique(("section", title));
        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::click());
        let text_r = widgets::text_left(ui.painter(), pos2(rect.min.x + sp::S2, rect.center().y), title, ty.caption_strong(), pal.text_3, w);
        if resp.hovered() {
            let ic = if open { Icon::AngleDown } else { Icon::AngleRight };
            icons::paint(ui.painter(), ic, Rect::from_min_size(pos2(text_r.max.x + sp::HALF, rect.center().y - 5.0), vec2(10.0, 10.0)), pal.text_3);
        }
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        open
    }

    fn is_current(&self, loc: &Location) -> bool {
        match (&self.p.loc, loc) {
            (Location::Dir(a), Location::Dir(b)) => a == b,
            (a, b) => a == b,
        }
    }

    fn row_base(&mut self, ui: &mut Ui, height: f32, active: bool, drop_path: Option<&PathBuf>, salt: &str) -> (Rect, egui::Response, bool) {
        self.row_base_ex(ui, height, active, drop_path, salt, false)
    }

    fn row_base_ex(&mut self, ui: &mut Ui, height: f32, active: bool, drop_path: Option<&PathBuf>, salt: &str, draggable: bool) -> (Rect, egui::Response, bool) {
        let pal = self.pal.clone();
        let w = ui.available_width();
        let (outer, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
        let rect = outer.shrink2(vec2(sp::S1, 0.0));
        let sense = if draggable { Sense::click_and_drag() } else { Sense::click() };
        let resp = ui.interact(rect, Id::unique(("side", salt, draggable)), sense);
        let drop = drop_path.is_some_and(|p| self.drop_target(ui, rect, p));
        let fill = if active { pal.selection_muted } else if resp.hovered() || drop { pal.hover } else { egui::Color32::TRANSPARENT };
        ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
        if drop {
            ui.painter().rect_stroke(rect, cr(sp::R_MD), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        }
        (rect, resp, drop)
    }

    fn place_row(&mut self, ui: &mut Ui, p: &Place) {
        self.place_row_ex(ui, p, false);
    }

    fn place_row_ex(&mut self, ui: &mut Ui, p: &Place, draggable: bool) -> (Rect, egui::Response) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let active = self.is_current(&p.loc);
        let path = if let Location::Dir(d) = &p.loc { Some(d.clone()) } else { None };
        let salt = format!("{:?}", p.loc);
        let (rect, resp, _) = self.row_base_ex(ui, sp::SIDEBAR_ROW_H, active, path.as_ref(), &salt, draggable);
        let ir = Rect::from_min_size(pos2(rect.min.x + sp::S1, rect.center().y - 8.0), vec2(sp::ICON, sp::ICON));
        if !p.removable || !path.as_ref().is_some_and(|d| self.paint_custom(ui, d, ir)) {
            icons::paint(ui.painter(), p.icon, ir, if active { pal.text } else { pal.text_2 });
        }
        widgets::text_left(ui.painter(), pos2(ir.max.x + sp::S1, rect.center().y), &p.label, ty.body(), pal.text, rect.max.x - ir.max.x - sp::S2);
        if resp.clicked() {
            self.actions.push(Action::Navigate(p.loc.clone()));
        }
        // (Network paths are skipped: checking them every frame could stall.)
        if p.removable && path.as_ref().is_some_and(|d| !d.as_os_str().to_string_lossy().starts_with(r"\\") && !d.exists()) {
            // Pinned folder that was moved or deleted.
            ui.painter().text(pos2(rect.max.x - sp::S1, rect.center().y), Align2::RIGHT_CENTER, "!", ty.body_strong(), pal.danger);
        }
        if let Some(path) = path {
            let mut acts = Vec::new();
            let removable = p.removable;
            resp.context_menu(|ui| {
                widgets::prepare_menu(ui);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::FolderOpen.into()), "Abrir", "", false).clicked() {
                    acts.push(Action::Navigate(Location::Dir(path.clone())));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::TerminalSquare.into()), "Abrir no Terminal", "", false).clicked() {
                    acts.push(Action::Terminal(path.clone()));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Export.into()), "Abrir no Explorador", "", false).clicked() {
                    acts.push(Action::ShowInExplorer(path.clone()));
                }
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Plus.into()), "Abrir em nova aba", "", false).clicked() {
                    acts.push(Action::NewTab(Location::Dir(path.clone())));
                }
                widgets::menu_separator(ui, &pal);
                if removable {
                    if widgets::menu_item(ui, &pal, ty, Some(Icon::Palette.into()), "Alterar ícone…", "", false).clicked() {
                        acts.push(Action::PinIcon(path.clone()));
                    }
                    if widgets::menu_item(ui, &pal, ty, Some(Icon::Pin.into()), "Desafixar", "", false).clicked() {
                        acts.push(Action::RemoveFavorite(path.clone()));
                    }
                } else if widgets::menu_item(ui, &pal, ty, Some(Icon::Pin.into()), "Fixar na barra lateral", "", false).clicked() {
                    acts.push(Action::AddFavorite(path.clone()));
                }
            });
            self.actions.extend(acts);
        } else if p.loc == Location::Recents {
            let mut acts = Vec::new();
            resp.context_menu(|ui| {
                widgets::prepare_menu(ui);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Clock.into()), "Abrir", "", false).clicked() {
                    acts.push(Action::Navigate(Location::Recents));
                }
                widgets::menu_separator(ui, &pal);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Brush.into()), "Limpar recentes…", "", true).clicked() {
                    acts.push(Action::AskClearRecents);
                }
            });
            self.actions.extend(acts);
        }
        (rect, resp)
    }

    fn drive_row(&mut self, ui: &mut Ui, icon: Icon, d: &crate::shell::Drive) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let (title, root, used, free, total) = (d.title(), d.root.clone(), (d.total > 0).then(|| d.used_fraction()), d.free, d.total);
        let label = title.as_str();
        let local = matches!(d.kind, DriveKind::Fixed | DriveKind::Removable);
        let (letter, can_format, can_eject) = (d.letter, local && !d.system, d.ejectable);
        let loc = Location::Dir(root.clone());
        let active = self.is_current(&loc);
        let h = if used.is_some() { sp::S5 + sp::S1 } else { sp::SIDEBAR_ROW_H };
        let (rect, resp, _) = self.row_base(ui, h, active, Some(&root), label);
        let cy = if used.is_some() { rect.min.y + sp::S2 } else { rect.center().y };
        let ir = Rect::from_min_size(pos2(rect.min.x + sp::S1, cy - 8.0), vec2(sp::ICON, sp::ICON));
        icons::paint(ui.painter(), icon, ir, if active { pal.text } else { pal.text_2 });
        let tx = ir.max.x + sp::S1;
        widgets::text_left(ui.painter(), pos2(tx, cy), label, ty.body(), pal.text, rect.max.x - tx - sp::S1);
        if let Some(f) = used {
            let bar = Rect::from_min_size(pos2(tx, rect.max.y - sp::S1 - sp::S1 - 2.0), vec2(rect.max.x - tx - sp::S1, 4.0));
            widgets::usage_bar(ui.painter(), bar, f, &pal, f > 0.92);
        }
        let resp = if total > 0 {
            resp.on_hover_text(format!("{} livres de {}", util::format_size(free), util::format_size(total)))
        } else {
            resp
        };
        if resp.clicked() {
            self.actions.push(Action::Navigate(loc));
        }
        let mut acts = Vec::new();
        resp.context_menu(|ui| {
            widgets::prepare_menu(ui);
            if widgets::menu_item(ui, &pal, ty, Some(Icon::FolderOpen.into()), "Abrir", "", false).clicked() {
                acts.push(Action::Navigate(Location::Dir(root.clone())));
            }
            if widgets::menu_item(ui, &pal, ty, Some(Icon::Plus.into()), "Abrir em nova aba", "", false).clicked() {
                acts.push(Action::NewTab(Location::Dir(root.clone())));
            }
            if local {
                widgets::menu_separator(ui, &pal);
                if widgets::menu_item(ui, &pal, ty, Some(Icon::Rename.into()), "Renomear…", "", false).clicked() {
                    acts.push(Action::RenameDrive(letter));
                }
                if can_format && widgets::menu_item(ui, &pal, ty, Some(Icon::Brush.into()), "Formatar…", "", false).clicked() {
                    acts.push(Action::FormatDrive(letter));
                }
                if can_eject && widgets::menu_item(ui, &pal, ty, Some(Icon::Eject.into()), "Ejetar", "", false).clicked() {
                    acts.push(Action::EjectDrive(letter));
                }
            }
            widgets::menu_separator(ui, &pal);
            if widgets::menu_item(ui, &pal, ty, Some(Icon::InfoCircle.into()), "Propriedades", "", false).clicked() {
                acts.push(Action::Properties(root.clone()));
            }
        });
        self.actions.extend(acts);
    }
}

/// Index a row dragged to pointer height `y` would be inserted at.
fn rows_insert_index(rows: &[Rect], y: f32) -> usize {
    rows.iter().position(|r| y < r.center().y).unwrap_or(rows.len())
}

impl App {
    /// Icon of a pinned folder (the user's choice, or a plain folder).
    pub fn pin_icon(&self, path: &std::path::Path) -> Icon {
        self.settings.pin_icons.get(&path.display().to_string()).and_then(|n| Icon::from_name(n)).unwrap_or(Icon::Folder)
    }

    /// Grid of the icon library for a pinned folder.
    pub fn icon_picker(&mut self, ctx: &egui::Context) {
        let Some(path) = self.icon_pick.clone() else { return };
        let (pal, ty) = (self.pal.clone(), self.ty);
        let current = self.pin_icon(&path);
        let key = path.display().to_string();
        let custom = self.settings.pin_icons.get(&key).is_some_and(|s| s.starts_with("rgba:"));
        let mut chosen: Option<Option<Icon>> = None;
        let mut close = false;
        let filter_id = Id::unique("icon-filter");
        let mut filter = ctx.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_default();
        let modal = egui::Modal::new(Id::unique("nx-icon-pick"))
            .backdrop_color(egui::Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
            .frame(
                egui::Frame::new()
                    .fill(pal.elevated)
                    .corner_radius(cr(sp::R_XL))
                    .inner_margin(sp::S3 as i8)
                    .stroke(Stroke::new(1.0, pal.elevated_border)),
            )
            .show(ctx, |ui| {
                ui.set_width(452.0);
                ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(sp::S4, sp::S4), Sense::hover());
                    if !self.paint_custom(ui, &path, r) {
                        icons::paint(ui.painter(), current, r, pal.accent);
                    }
                    ui.label(egui::RichText::new(format!("Ícone de “{}”", util::display_name(&path))).font(ty.title()).color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, &pal, Icon::X, "Fechar (Esc)", false).clicked() {
                            close = true;
                        }
                    });
                });
                let w = ui.available_width();
                widgets::search_field(ui, &pal, ty, filter_id.with("edit"), &mut filter, "Filtrar ícones", "", w);
                let f = filter.trim().to_lowercase();
                let list: Vec<Icon> = Icon::ALL.iter().copied().filter(|i| f.is_empty() || i.name().contains(&f)).collect();
                let cell = 44.0;
                let cols = ((w / cell).floor() as usize).max(1);
                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for row in list.chunks(cols) {
                        ui.horizontal(|ui| {
                            for ic in row {
                                let (r, resp) = ui.allocate_exact_size(vec2(cell, cell), Sense::click());
                                let on = *ic == current && !custom;
                                let fill = if on { pal.accent_soft } else if resp.hovered() { pal.hover } else { egui::Color32::TRANSPARENT };
                                ui.painter().rect_filled(r.shrink(2.0), cr(sp::R_MD), fill);
                                if on {
                                    ui.painter().rect_stroke(r.shrink(2.0), cr(sp::R_MD), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                                }
                                icons::paint_centered(ui.painter(), *ic, r, 20.0, if on { pal.accent } else { pal.text });
                                if resp.on_hover_text(ic.name()).clicked() {
                                    chosen = Some(Some(*ic));
                                }
                            }
                        });
                    }
                    if list.is_empty() {
                        ui.label(egui::RichText::new("Nenhum ícone encontrado").font(ty.small()).color(pal.text_3));
                    }
                });
                ui.add_space(sp::S1);
                ui.horizontal(|ui| {
                    if widgets::button(ui, &pal, ty, "Escolher imagem", true, false).clicked() {
                        let start = self.places.pictures.clone().unwrap_or_else(|| self.places.home.clone());
                        self.pick_folder_for("Escolher imagem", "Usar imagem", start, crate::picker::PickFor::PinImage(path.clone()));
                        close = true;
                    }
                    if widgets::button(ui, &pal, ty, "Restaurar padrão", false, false).clicked() {
                        chosen = Some(None);
                    }
                });
            });
        ctx.data_mut(|d| d.insert_temp(filter_id, filter));
        if let Some(c) = chosen {
            let key = path.display().to_string();
            match c {
                Some(ic) => {
                    self.settings.pin_icons.insert(key, ic.name().to_string());
                }
                None => {
                    self.settings.pin_icons.remove(&key);
                }
            }
            close = true;
        }
        if close || modal.should_close() {
            self.icon_pick = None;
            ctx.data_mut(|d| d.remove::<String>(filter_id));
        }
    }
}

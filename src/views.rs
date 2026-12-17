//! The content panel: columns, list and grid views, plus the status bar.

use crate::app::{Action, App, Location};
use crate::fsmodel::Entry;
use crate::icons::{self, Icon};
use crate::settings::{SortKey, ViewMode};
use crate::shell;
use crate::theme::{Palette, Type, sp};
use crate::thumbs::{ThumbKind, bucket};
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Id, Key, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2,
    text::LayoutJob, vec2,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Rubber-band (marquee) selection: started by dragging on empty space.
pub struct Marquee {
    /// Which view/column owns it.
    key: Id,
    /// Start point relative to the scrolled content (so it survives scrolling).
    origin: egui::Pos2,
    /// Selection kept from before (Ctrl/Shift extends instead of replacing).
    base: HashSet<PathBuf>,
}

/// What a row/tile needs to know about its state.
#[derive(Clone, Copy, PartialEq)]
pub enum Highlight {
    None,
    /// Selected in the focused list.
    Active,
    /// On the path / selected but not focused.
    Muted,
}

pub struct ItemCtx<'a> {
    pub entries: &'a [Entry],
    pub order: &'a [u32],
    /// Folder containing the items (None for search/recents).
    pub dir: Option<&'a Path>,
    pub columns: bool,
}

impl ItemCtx<'_> {
    fn paths(&self) -> Vec<PathBuf> {
        self.order.iter().map(|&i| self.entries[i as usize].path.clone()).collect()
    }
}

impl App {
    /// Widget id salted with the pane, so two panes showing the same folder
    /// never share ids.
    pub fn pid(&self, source: impl std::hash::Hash + std::fmt::Debug) -> Id {
        Id::unique((self.p.uid, source))
    }

    /// One file pane: content panel + status bar. `focused` draws the focus
    /// ring when the tab is split in two.
    pub fn content(&mut self, ui: &mut Ui, rect: Rect, split: bool) {
        let pal = self.pal.clone();
        ui.painter().rect_filled(rect, cr(sp::R_LG), pal.content_bg);
        crate::fx::paint(ui.painter(), rect, cr(sp::R_LG), &self.settings, &pal);
        let focused = split && !self.drawing_inactive;
        let border = if focused { Stroke::new(1.5, pal.accent.gamma_multiply(0.7)) } else { Stroke::new(1.0, pal.content_border) };

        let status = Rect::from_min_max(pos2(rect.min.x, rect.max.y - sp::STATUS_H), rect.max);
        let body = Rect::from_min_max(rect.min + vec2(1.0, 1.0), pos2(rect.max.x - 1.0, status.min.y));

        let outer = ui;
        let mut ui = outer.new_child(
            egui::UiBuilder::new().id_salt(("pane", self.p.uid)).max_rect(body).layout(egui::Layout::top_down(Align::Min)),
        );
        ui.set_clip_rect(body);

        match self.p.loc.clone() {
            Location::Overview if self.editing_preview() => {
                let mut page = body;
                page.max.x -= self.preview_w(body.width()).min(body.width());
                if page.width() > 0.0 {
                    let mut overview = crate::app::child(&mut ui, page);
                    overview.set_clip_rect(page);
                    self.overview_page(&mut overview, page);
                }
                self.preview_pane(&mut ui, Rect::from_min_max(page.right_top(), body.max), None);
            }
            Location::Overview => self.overview_page(&mut ui, body),
            Location::Recents => {
                let key = self.order_key(true);
                let (entries, order, loading) = match &mut self.recents {
                    Some(r) => (r.entries.clone(), r.ordered(&key), r.loading),
                    None => (Arc::new(Vec::new()), Arc::new(Vec::new()), true),
                };
                self.list_or_grid(&mut ui, body, entries, order, None, loading, None, "Nenhum item recente");
            }
            Location::RecycleBin => {
                let body = self.recycle_bar(&mut ui, body);
                let key = self.order_key(true);
                let (entries, order, loading) = match &mut self.recycle_list {
                    Some(r) => (r.entries.clone(), r.ordered(&key), r.loading),
                    None => (Arc::new(Vec::new()), Arc::new(Vec::new()), true),
                };
                let mut cui = crate::app::child(&mut ui, body);
                cui.set_clip_rect(body);
                self.list_or_grid(&mut cui, body, entries, order, None, loading, None, "A Lixeira está vazia");
            }
            Location::Search { .. } => {
                let key = self.order_key(false);
                let (entries, order, loading) = match &mut self.p.search {
                    Some(s) => (s.results.entries.clone(), s.results.ordered(&key), !s.done),
                    None => (Arc::new(Vec::new()), Arc::new(Vec::new()), false),
                };
                let empty = if loading { "Buscando…" } else { "Nenhum resultado" };
                self.list_or_grid(&mut ui, body, entries, order, None, false, None, empty);
            }
            Location::Dir(dir) => {
                self.visible_dirs.push(dir.clone());
                if self.settings.view_mode == ViewMode::Columns {
                    self.columns_view(&mut ui, body, &dir);
                } else {
                    let (entries, order, loading, error) = self.listing(&dir, true);
                    let empty = if self.p.search_text.trim().is_empty() { "Pasta vazia" } else { "Nenhum item corresponde ao filtro" };
                    self.list_or_grid(&mut ui, body, entries, order, Some(dir.clone()), loading, error, empty);
                }
            }
        }
        // Dropping onto the other pane's empty space targets its folder.
        if self.drag.active && self.drawing_inactive && self.drag.target.is_none() && outer.rect_contains_pointer(body) {
            if let Some(d) = self.current_dir() {
                if !self.drag.paths.iter().all(|s| s.parent() == Some(d.as_path())) && !self.drag.paths.iter().any(|s| d.starts_with(s)) {
                    self.drag.target = Some(d);
                    outer.painter().rect_filled(body, cr(sp::R_LG), pal.accent.gamma_multiply(0.08));
                }
            }
        }
        let drop_here = self.drag.active && self.drag.target.as_deref() == self.current_dir().as_deref() && outer.rect_contains_pointer(body);
        let border = if drop_here { Stroke::new(2.0, pal.accent) } else { border };
        outer.painter().rect_stroke(rect, cr(sp::R_LG), border, StrokeKind::Inside);
        let mut sui = outer.new_child(
            egui::UiBuilder::new().id_salt(("pane-status", self.p.uid)).max_rect(status).layout(egui::Layout::top_down(Align::Min)),
        );
        self.status_bar(&mut sui, status);
        self.p.scroll_to_cursor = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn list_or_grid(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        entries: Arc<Vec<Entry>>,
        order: Arc<Vec<u32>>,
        dir: Option<PathBuf>,
        loading: bool,
        error: Option<String>,
        empty: &str,
    ) {
        let show_preview = self.editing_preview() || (self.settings.show_preview && body.width() > 640.0);
        let pw = self.preview_w(body.width());
        let main = if show_preview { Rect::from_min_max(body.min, pos2(body.max.x - pw, body.max.y)) } else { body };
        let ictx = ItemCtx { entries: &entries, order: &order, dir: dir.as_deref(), columns: false };
        let mut child = crate::app::child(ui, main);
        child.set_clip_rect(main);
        if self.settings.view_mode == ViewMode::Grid {
            self.grid_view(&mut child, main, &ictx);
        } else {
            self.list_view(&mut child, main, &ictx);
        }
        if order.is_empty() {
            let msg = if loading { "Carregando…" } else if let Some(e) = &error { e.as_str() } else { empty };
            self.empty_state(ui, main, msg, error.is_some());
        }
        if show_preview {
            let prect = Rect::from_min_max(pos2(main.max.x, body.min.y), body.max);
            widgets::hairline(ui.painter(), prect.left_top(), prect.left_bottom(), self.pal.separator);
            let target = self.p.sel.selected_entry(&entries).cloned();
            let target = target.or_else(|| dir.as_ref().and_then(|d| Entry::from_path(d)));
            let mut pui = crate::app::child(ui, prect);
            pui.set_clip_rect(prect);
            self.preview_pane(&mut pui, prect, target);
            self.preview_splitter(ui, prect.min.x, prect.y_range(), pw, Self::preview_max(body.width()));
        }
    }

    /// Preview width for a pane `avail` wide: the user's choice, kept so the
    /// listing never gets squeezed below ~40% of the pane.
    pub fn preview_w(&self, avail: f32) -> f32 {
        self.settings.preview_width.clamp(sp::PREVIEW_MIN, Self::preview_max(avail))
    }

    pub fn preview_max(avail: f32) -> f32 {
        (avail * 0.6).max(sp::PREVIEW_MIN).min(sp::PREVIEW_MAX)
    }

    /// Draggable divider on the preview's left edge (double-click resets).
    fn preview_splitter(&mut self, ui: &mut Ui, x: f32, y: egui::Rangef, shown_w: f32, max_w: f32) {
        let handle = Rect::from_x_y_ranges(x - 3.0..=x + 3.0, y);
        let r = ui.interact(handle, self.pid("preview-resize"), Sense::click_and_drag());
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            widgets::hairline(ui.painter(), pos2(x, y.min), pos2(x, y.max), self.pal.accent);
        }
        // Track the absolute pointer offset from the press point against the
        // width shown at press time, so the threshold / fast moves lose nothing.
        let start_id = r.id.with("start");
        if r.drag_started() {
            ui.ctx().data_mut(|d| d.insert_temp(start_id, shown_w));
        }
        if r.dragged() {
            let start = ui.ctx().data(|d| d.get_temp::<f32>(start_id)).unwrap_or(shown_w);
            let (origin, now) = ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos()));
            if let (Some(o), Some(n)) = (origin, now) {
                // Dragging left grows the preview.
                self.settings.preview_width = (start - (n.x - o.x)).clamp(sp::PREVIEW_MIN, max_w);
            }
        }
        if r.drag_stopped() {
            self.settings.preview_width = util::snap8(self.settings.preview_width);
        }
        if r.double_clicked() {
            self.settings.preview_width = sp::PREVIEW_W;
        }
    }

    fn empty_state(&self, ui: &mut Ui, rect: Rect, msg: &str, error: bool) {
        let pal = &self.pal;
        let c = rect.center() - vec2(0.0, sp::S3);
        let icon = if error { Icon::InfoCircle } else { Icon::FolderOpen };
        icons::paint_centered(ui.painter(), icon, Rect::from_center_size(c, vec2(sp::S5, sp::S5)), sp::S5, pal.text_3);
        ui.painter().text(c + vec2(0.0, sp::S5), Align2::CENTER_CENTER, msg, self.ty.body(), pal.text_3);
    }

    /// Recycle Bin header: summary and the main actions. Returns the rest.
    fn recycle_bar(&mut self, ui: &mut Ui, body: Rect) -> Rect {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let bar = Rect::from_min_size(body.min, vec2(body.width(), sp::S6));
        let (bytes, n) = *self.recycle.lock().unwrap();
        let text = if n == 0 { "A Lixeira está vazia".to_string() } else { format!("{} · {}", util::format_count(n as usize, "item", "itens"), util::format_size(bytes)) };
        icons::paint(ui.painter(), Icon::Trash2, Rect::from_min_size(pos2(bar.min.x + sp::S2, bar.center().y - 8.0), vec2(sp::ICON, sp::ICON)), pal.text_2);
        widgets::text_left(ui.painter(), pos2(bar.min.x + sp::S2 + sp::ICON + sp::S1, bar.center().y), &text, ty.body(), pal.text_2, bar.width() * 0.5);
        let mut bui = ui.new_child(
            egui::UiBuilder::new().max_rect(bar.shrink2(vec2(sp::S2, 0.0))).layout(egui::Layout::right_to_left(Align::Center)),
        );
        bui.spacing_mut().item_spacing.x = sp::S1;
        let sel = self.p.sel.paths().iter().filter(|p| self.recycle_items.contains_key(*p)).count();
        if n > 0 && widgets::button(&mut bui, &pal, ty, "Esvaziar Lixeira", false, true).clicked() {
            self.actions.push(Action::AskEmptyRecycleBin);
        }
        if sel > 0 {
            let label = if sel == 1 { "Restaurar".to_string() } else { format!("Restaurar {sel} itens") };
            if widgets::button(&mut bui, &pal, ty, &label, true, false).clicked() {
                self.actions.push(Action::Restore { all: false });
            }
        } else if n > 0 && widgets::button(&mut bui, &pal, ty, "Restaurar tudo", false, false).clicked() {
            self.actions.push(Action::Restore { all: true });
        }
        widgets::hairline(ui.painter(), pos2(body.min.x, bar.max.y), pos2(body.max.x, bar.max.y), pal.separator);
        Rect::from_min_max(pos2(body.min.x, bar.max.y + 1.0), body.max)
    }

    // -----------------------------------------------------------------------
    // Shared item behaviour

    /// Click / double-click / drag / context menu for one item. Dragging
    /// from outside `grab` (the icon + name) starts a rubber-band selection
    /// instead of moving the item; returns true then.
    fn item_interact(&mut self, ui: &Ui, resp: &Response, e: &Entry, ictx: &ItemCtx, grab: Option<Rect>) -> bool {
        let mut marquee = false;
        let mods = ui.input(|i| i.modifiers);
        if resp.clicked() {
            self.commit_rename_if_other(&e.path);
            if ictx.columns {
                let dir = ictx.dir.unwrap().to_path_buf();
                if (mods.ctrl || mods.shift) && Some(dir.as_path()) == self.current_dir().as_deref() {
                    self.click_item(&e.path, &ictx.paths(), mods);
                } else {
                    self.actions.push(Action::Focus { dir, item: Some(e.path.clone()) });
                }
            } else if mods.shift {
                let paths = ictx.paths();
                self.click_item(&e.path, &paths, mods);
            } else {
                self.click_item(&e.path, &[], mods);
            }
        }
        if resp.double_clicked() && !mods.ctrl && !mods.shift {
            if ictx.columns && e.is_dir {
                self.actions.push(Action::Focus { dir: e.path.clone(), item: None });
            } else {
                self.actions.push(Action::OpenEntry(e.path.clone(), e.is_dir));
            }
        }
        if resp.secondary_clicked() && !self.p.sel.contains(&e.path) {
            if ictx.columns {
                self.actions.push(Action::Focus { dir: ictx.dir.unwrap().to_path_buf(), item: Some(e.path.clone()) });
            }
            self.p.sel.only(&e.path);
        }
        let in_bin = self.p.loc == Location::RecycleBin;
        if resp.drag_started_by(egui::PointerButton::Primary) && self.p.rename.is_none() {
            let origin = ui.input(|i| i.pointer.press_origin());
            // Deleted items aren't dragged anywhere: the drag selects instead.
            if in_bin || grab.is_some_and(|g| origin.is_some_and(|o| !g.contains(o))) {
                marquee = true;
            } else {
                self.begin_drag(&e.path);
            }
        }
        let (pal, ty) = (self.pal.clone(), self.ty);
        let sel_count = self.p.sel.paths().len().max(1);
        let mut acts = Vec::new();
        let favorite = self.settings.favorites.contains(&e.path);
        let other = self.other_pane_dir().is_some();
        let recents = self.p.loc == Location::Recents;
        if in_bin {
            resp.context_menu(|ui| recycle_item_menu(ui, &pal, ty, e, sel_count, &mut acts));
        } else {
            resp.context_menu(|ui| item_menu(ui, &pal, ty, e, sel_count, favorite, other, recents, &mut acts));
        }
        // Middle-click a folder: open it in a new tab.
        if resp.middle_clicked() && e.is_dir {
            acts.push(Action::NewTab(Location::Dir(e.path.clone())));
        }
        self.actions.extend(acts);
        marquee
    }

    /// Drive a rubber-band selection for one scrolled view. `start`: a drag
    /// began on empty space this frame. `rect_of(i)` is item `i`'s rect
    /// relative to `content_min` (the scrolled content's top-left).
    #[allow(clippy::too_many_arguments)]
    fn marquee(
        &mut self,
        ui: &Ui,
        key: Id,
        start: bool,
        content_min: egui::Pos2,
        n: usize,
        rect_of: impl Fn(usize) -> Rect,
        path_of: impl Fn(usize) -> PathBuf,
    ) {
        let mods = ui.input(|i| i.modifiers);
        if start && self.p.rename.is_none() {
            if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
                let base = if mods.ctrl || mods.shift { self.p.sel.paths().clone() } else { HashSet::new() };
                self.p.marquee = Some(Marquee { key, origin: o - content_min.to_vec2(), base });
            }
        }
        let Some(m) = self.p.marquee.as_ref().filter(|m| m.key == key) else { return };
        if !ui.input(|i| i.pointer.primary_down()) {
            self.p.marquee = None;
            return;
        }
        let Some(pos) = ui.input(|i| i.pointer.latest_pos()) else { return };
        let band = Rect::from_two_pos(m.origin, pos - content_min.to_vec2());
        let mut set = m.base.clone();
        let (mut first, mut last) = (None, None);
        for i in 0..n {
            if rect_of(i).intersects(band) {
                let p = path_of(i);
                if first.is_none() {
                    first = Some(p.clone());
                }
                last = Some(p.clone());
                set.insert(p);
            }
        }
        self.p.sel.replace(set);
        if last.is_some() {
            self.p.sel.anchor = first;
            self.p.sel.cursor = last;
        }
        self.p.scroll_to_cursor = false;

        let screen = band.translate(content_min.to_vec2());
        let accent = self.pal.accent;
        ui.painter().rect_filled(screen, cr(2), accent.gamma_multiply(0.14));
        ui.painter().rect_stroke(screen, cr(2), Stroke::new(1.0, accent.gamma_multiply(0.9)), StrokeKind::Inside);

        // Auto-scroll while the pointer is near (or past) the top/bottom edge.
        let clip = ui.clip_rect();
        let edge = sp::S3;
        let dy = if pos.y < clip.min.y + edge {
            (clip.min.y + edge - pos.y).min(sp::S6)
        } else if pos.y > clip.max.y - edge {
            -(pos.y - (clip.max.y - edge)).min(sp::S6)
        } else {
            0.0
        };
        if dy != 0.0 {
            ui.scroll_with_delta(vec2(0.0, dy * 0.5));
        }
        ui.ctx().request_repaint();
    }

    fn background_interact(&mut self, resp: &Response, dir: Option<&Path>, columns: bool) {
        if resp.clicked() {
            self.commit_rename_if_other(Path::new(""));
            if columns {
                if let Some(d) = dir {
                    self.actions.push(Action::Focus { dir: d.to_path_buf(), item: None });
                }
            } else {
                self.p.sel.clear();
            }
        }
        let (pal, ty) = (self.pal.clone(), self.ty);
        let Some(dir) = dir else {
            if self.p.loc == Location::Recents {
                let mut acts = Vec::new();
                resp.context_menu(|ui| recents_menu(ui, &pal, ty, &mut acts));
                self.actions.extend(acts);
            }
            if self.p.loc == Location::RecycleBin {
                let mut acts = Vec::new();
                let has = !self.recycle_items.is_empty();
                resp.context_menu(|ui| recycle_bg_menu(ui, &pal, ty, has, &mut acts));
                self.actions.extend(acts);
            }
            return;
        };
        let mut acts = Vec::new();
        let d = dir.to_path_buf();
        resp.context_menu(|ui| background_menu(ui, &pal, ty, &d, &mut acts));
        self.actions.extend(acts);
    }

    fn commit_rename_if_other(&mut self, path: &Path) {
        if self.p.rename.as_ref().is_some_and(|r| r.path != path) {
            self.commit_rename();
        }
    }

    /// Inline rename editor; returns true if it's drawn for this entry.
    fn rename_editor(&mut self, ui: &mut Ui, e: &Entry, rect: Rect, center: bool) -> bool {
        let id = self.pid("rename-edit");
        let Some(r) = &mut self.p.rename else { return false };
        if r.path != e.path {
            return false;
        }
        let pal = &self.pal;
        let mut edit = egui::TextEdit::singleline(&mut r.text)
            .id(id)
            .font(self.ty.body())
            .text_color(pal.text)
            .background_color(pal.elevated)
            .margin(egui::Margin::symmetric(sp::HALF as i8, 2))
            .desired_width(rect.width());
        if center {
            edit = edit.align(egui::Align2::CENTER_TOP);
        }
        let resp = ui.put(rect, edit);
        if r.focus {
            r.focus = false;
            resp.request_focus();
            // Select the name without the extension, like Explorer.
            let stem = if e.is_dir { r.text.chars().count() } else { r.text.rfind('.').map(|i| r.text[..i].chars().count()).unwrap_or(r.text.chars().count()) };
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                use egui::text::{CCursor, CCursorRange};
                state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(stem))));
                state.store(ui.ctx(), id);
            }
        }
        if resp.lost_focus() {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.p.rename = None;
            } else {
                self.commit_rename();
            }
        }
        true
    }

    fn item_highlight(&self, e: &Entry, active_list: bool) -> Highlight {
        if self.p.sel.contains(&e.path) {
            if active_list && !self.drawing_inactive { Highlight::Active } else { Highlight::Muted }
        } else {
            Highlight::None
        }
    }

    /// Small (16 pt) icon for a row, using the shell icon for apps/shortcuts.
    fn paint_small_icon(&mut self, ui: &Ui, e: &Entry, rect: Rect, hl: Highlight) {
        let ppp = ui.ctx().pixels_per_point();
        if self.settings.grid_thumbnails && e.kind == crate::fsmodel::Kind::Image {
            if let Some((tex, size)) = self.thumbs.get(&e.path, bucket(sp::ICON * ppp), ThumbKind::Thumbnail) {
                let fit = fit_rect(rect, size);
                ui.painter().image(tex, fit, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);
                return;
            }
        }
        if e.kind.wants_shell_icon() {
            if let Some((tex, _)) = self.thumbs.get(&e.path, bucket(sp::ICON * ppp), ThumbKind::Icon) {
                ui.painter().image(tex, icons::snap(rect, ppp), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                return;
            }
        }
        let (ic, mut color) = e.icon(&self.pal);
        if hl == Highlight::Active {
            color = Color32::WHITE;
        }
        icons::paint(ui.painter(), ic, rect, color);
    }

    fn row_colors(&self, hl: Highlight) -> (Color32, Color32, Color32) {
        let pal = &self.pal;
        match hl {
            Highlight::Active => (pal.accent, pal.on_accent, Color32::from_white_alpha(190)),
            Highlight::Muted => (pal.selection_muted, pal.text, pal.text_2),
            Highlight::None => (Color32::TRANSPARENT, pal.text, pal.text_2),
        }
    }

    /// Vertical-only: `scroll_to_rect` applies to every enclosing scroll area,
    /// so pin the x-range to what is already visible to keep the outer
    /// horizontal (columns) scroll position untouched.
    fn scroll_into_view(&self, ui: &Ui, rect: Rect) {
        let cx = ui.clip_rect().center().x;
        let r = Rect::from_x_y_ranges(cx..=cx, rect.y_range());
        ui.scroll_to_rect(r.expand2(vec2(0.0, sp::S1)), None);
    }

    // -----------------------------------------------------------------------
    // List view

    fn list_view(&mut self, ui: &mut Ui, rect: Rect, ictx: &ItemCtx) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let row_h = self.settings.row_height();
        let show_loc = ictx.dir.is_none();
        let w = rect.width();
        // Search/Recents mix folders, so "where" beats "kind" for space.
        let show_kind = if show_loc { w > 880.0 } else { w > 620.0 };
        let show_date = if show_loc { w > 680.0 } else { w > 500.0 };
        let size_w = 96.0;
        let kind_w = if show_kind { 152.0 } else { 0.0 };
        let date_w = if show_date { 160.0 } else { 0.0 };
        let loc_w = if show_loc && w > 400.0 { 192.0 } else { 0.0 };
        let pad = sp::S1;

        // Header
        let header = Rect::from_min_size(rect.min, vec2(w, sp::S4));
        let x_size = header.max.x - pad - size_w;
        let x_kind = x_size - kind_w;
        let x_date = x_kind - date_w;
        let x_loc = x_date - loc_w;
        let name_right = x_loc - sp::S1;
        let mut cols: Vec<(f32, f32, &str, Option<SortKey>, bool)> =
            vec![(header.min.x + pad + sp::S1, name_right, "Nome", Some(SortKey::Name), false)];
        if loc_w > 0.0 {
            cols.push((x_loc, x_loc + loc_w, "Local", None, false));
        }
        if date_w > 0.0 {
            let label = if self.p.loc == Location::RecycleBin { "Excluído em" } else { "Modificado" };
            cols.push((x_date, x_date + date_w, label, Some(SortKey::Modified), false));
        }
        if kind_w > 0.0 {
            cols.push((x_kind, x_kind + kind_w, "Tipo", Some(SortKey::Kind), false));
        }
        cols.push((x_size, x_size + size_w - sp::S1, "Tamanho", Some(SortKey::Size), true));
        for (i, (x0, x1, label, key, right)) in cols.iter().enumerate() {
            let r = Rect::from_min_max(pos2(*x0 - sp::HALF, header.min.y), pos2(*x1, header.max.y));
            let resp = ui.interact(r, self.pid(("hdr", i)), Sense::click());
            let active = *key == Some(self.settings.sort_key);
            let color = if active || resp.hovered() { pal.text } else { pal.text_2 };
            let tr = if *right {
                widgets::text_right(ui.painter(), pos2(*x1, r.center().y), label, ty.caption_strong(), color)
            } else {
                widgets::text_left(ui.painter(), pos2(*x0, r.center().y), label, ty.caption_strong(), color, x1 - x0)
            };
            if active {
                let ic = if self.settings.sort_desc { Icon::AngleDown } else { Icon::AngleUp };
                let ir = if *right {
                    Rect::from_min_size(pos2(tr.min.x - 16.0, r.center().y - 6.0), vec2(12.0, 12.0))
                } else {
                    Rect::from_min_size(pos2(tr.max.x + sp::HALF, r.center().y - 6.0), vec2(12.0, 12.0))
                };
                icons::paint(ui.painter(), ic, ir, pal.text_2);
            }
            if let (true, Some(k)) = (resp.clicked(), key) {
                self.actions.push(Action::Sort(*k));
            }
        }
        widgets::hairline(ui.painter(), pos2(rect.min.x, header.max.y), pos2(rect.max.x, header.max.y), pal.separator);

        let body = Rect::from_min_max(pos2(rect.min.x, header.max.y + 1.0), rect.max);
        let mut bui = crate::app::child(ui, body);
        bui.set_clip_rect(body);
        let n = ictx.order.len();
        let cursor_idx = if self.p.scroll_to_cursor {
            self.p.sel.cursor.as_ref().and_then(|c| ictx.order.iter().position(|&i| &ictx.entries[i as usize].path == c))
        } else {
            None
        };
        let salt = ("list", ictx.dir.map(Path::to_path_buf));
        egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show_viewport(&mut bui, |ui, vp| {
            let total = n as f32 * row_h + sp::S1 * 2.0;
            ui.set_min_height(total.max(vp.height()));
            let origin = ui.max_rect().min + vec2(0.0, sp::S1);
            let bg_rect = Rect::from_min_size(ui.max_rect().min, vec2(w, total.max(vp.height())));
            let bg = ui.interact(bg_rect, self.pid(("list-bg", ictx.dir)), Sense::click_and_drag());
            self.background_interact(&bg, ictx.dir, false);
            let mut start_band = bg.drag_started_by(egui::PointerButton::Primary);
            let content_min = ui.max_rect().min;

            let first = ((vp.min.y - sp::S1) / row_h).floor().max(0.0) as usize;
            let last = (((vp.max.y - sp::S1) / row_h).ceil().max(0.0) as usize).min(n);
            for vi in first..last {
                let e = &ictx.entries[ictx.order[vi] as usize];
                let r = Rect::from_min_size(origin + vec2(pad, vi as f32 * row_h), vec2(w - pad * 2.0, row_h));
                let resp = ui.interact(r, self.pid(("row", &e.path)), Sense::click_and_drag());
                let hl = self.item_highlight(e, true);
                let drop = e.is_dir && self.drop_target(ui, r, &e.path);
                let (fill, fg, fg2) = self.row_colors(hl);
                let fill = if fill == Color32::TRANSPARENT && (resp.hovered() || drop) { pal.hover } else { fill };
                ui.painter().rect_filled(r, cr(6), fill);
                if drop {
                    ui.painter().rect_stroke(r, cr(6), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                }
                let ir = Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
                self.paint_small_icon(ui, e, ir, hl);
                let name_x = ir.max.x + sp::S1;
                let name_rect = Rect::from_min_max(pos2(name_x - sp::HALF, r.min.y + 2.0), pos2(name_right, r.max.y - 2.0));
                let mut grab = name_rect.with_min_x(r.min.x);
                if !self.rename_editor(ui, e, name_rect, false) {
                    let name = e.display_name(self.settings.show_extensions);
                    let color = if e.hidden && hl != Highlight::Active { fg.gamma_multiply(0.6) } else { fg };
                    let tr = widgets::text_left(ui.painter(), pos2(name_x, r.center().y), name, ty.body(), color, name_right - name_x);
                    grab = Rect::from_min_max(pos2(r.min.x, r.min.y), pos2(tr.max.x + sp::S1, r.max.y));
                }
                let p = ui.painter();
                let y = r.center().y;
                if loc_w > 0.0 {
                    // Search results: show the folder relative to the search
                    // root (the useful tail), else the full parent path.
                    let parent = match (&self.p.loc, e.path.parent()) {
                        (Location::RecycleBin, _) => {
                            self.recycle_items.get(&e.path).and_then(|i| i.original.parent()).map(|p| p.display().to_string()).unwrap_or_default()
                        }
                        (Location::Search { root, .. }, Some(par)) => match par.strip_prefix(root) {
                            Ok(rel) if rel.as_os_str().is_empty() => util::display_name(root),
                            Ok(rel) => rel.display().to_string(),
                            Err(_) => par.display().to_string(),
                        },
                        (_, Some(par)) => par.display().to_string(),
                        _ => String::new(),
                    };
                    widgets::text_left(p, pos2(x_loc, y), &parent, ty.small(), fg2, loc_w - sp::S1);
                }
                if date_w > 0.0 {
                    let d = e.modified.map(util::format_date).unwrap_or_default();
                    widgets::text_left(p, pos2(x_date, y), &d, ty.small(), fg2, date_w - sp::S1);
                }
                if kind_w > 0.0 {
                    widgets::text_left(p, pos2(x_kind, y), &e.kind_label(), ty.small(), fg2, kind_w - sp::S1);
                }
                let size = if e.is_dir { "—".to_string() } else { util::format_size(e.size) };
                widgets::text_right(p, pos2(x_size + size_w - sp::S1, y), &size, ty.small(), fg2);
                start_band |= self.item_interact(ui, &resp, e, ictx, Some(grab));
            }
            let entries = ictx.entries;
            let order = ictx.order;
            self.marquee(
                ui,
                self.pid(("band-list", ictx.dir)),
                start_band,
                content_min,
                n,
                |i| Rect::from_min_size(pos2(pad, sp::S1 + i as f32 * row_h), vec2(w - pad * 2.0, row_h)),
                |i| entries[order[i] as usize].path.clone(),
            );
            if let Some(ci) = cursor_idx {
                let r = Rect::from_min_size(origin + vec2(0.0, ci as f32 * row_h), vec2(w, row_h));
                self.scroll_into_view(ui, r);
            }
        });
    }

    // -----------------------------------------------------------------------
    // Grid view

    fn grid_view(&mut self, ui: &mut Ui, rect: Rect, ictx: &ItemCtx) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let icon = self.settings.grid_size;
        let tile = vec2(icon + sp::S4, icon + sp::S6 + sp::S1);
        let gap = sp::S1;
        let pad = sp::S2;
        let w = rect.width();
        let cols = (((w - pad * 2.0 + gap) / (tile.x + gap)).floor() as usize).max(1);
        self.p.grid_cols = cols;
        // Spread leftover space evenly so the grid is centered.
        let used = cols as f32 * tile.x + (cols - 1) as f32 * gap;
        let x0 = rect.min.x + ((w - used) / 2.0).max(pad);
        let n = ictx.order.len();
        let rows = n.div_ceil(cols);
        let row_h = tile.y + gap;
        let cursor_idx = if self.p.scroll_to_cursor {
            self.p.sel.cursor.as_ref().and_then(|c| ictx.order.iter().position(|&i| &ictx.entries[i as usize].path == c))
        } else {
            None
        };
        let ppp = ui.ctx().pixels_per_point();
        let thumbs_on = self.settings.grid_thumbnails;
        let salt = ("grid", ictx.dir.map(Path::to_path_buf));
        egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show_viewport(ui, |ui, vp| {
            let total = rows as f32 * row_h + pad * 2.0;
            ui.set_min_height(total.max(vp.height()));
            let top = ui.max_rect().min.y + pad;
            let bg_rect = Rect::from_min_size(ui.max_rect().min, vec2(w, total.max(vp.height())));
            let bg = ui.interact(bg_rect, self.pid(("grid-bg", ictx.dir)), Sense::click_and_drag());
            self.background_interact(&bg, ictx.dir, false);
            let start_band = bg.drag_started_by(egui::PointerButton::Primary);
            let content_min = ui.max_rect().min;

            let first = ((vp.min.y - pad) / row_h).floor().max(0.0) as usize;
            let last = (((vp.max.y - pad) / row_h).ceil().max(0.0) as usize).min(rows);
            for row in first..last {
                for col in 0..cols {
                    let vi = row * cols + col;
                    if vi >= n {
                        break;
                    }
                    let e = &ictx.entries[ictx.order[vi] as usize];
                    let r = Rect::from_min_size(pos2(x0 + col as f32 * (tile.x + gap), top + row as f32 * row_h), tile);
                    let resp = ui.interact(r, self.pid(("tile", &e.path)), Sense::click_and_drag());
                    let hl = self.item_highlight(e, true);
                    let drop = e.is_dir && self.drop_target(ui, r, &e.path);
                    let icon_box = Rect::from_min_size(pos2(r.center().x - icon / 2.0, r.min.y + sp::S1), vec2(icon, icon));
                    let fill = match hl {
                        Highlight::None if resp.hovered() || drop => pal.hover,
                        Highlight::None => Color32::TRANSPARENT,
                        _ => pal.selection_muted,
                    };
                    ui.painter().rect_filled(r, cr(sp::R_MD), fill);
                    if drop {
                        ui.painter().rect_stroke(r, cr(sp::R_MD), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                    }

                    // Visual: thumbnail, shell icon or our icon.
                    let mut drawn = false;
                    let px = bucket(icon * ppp);
                    if thumbs_on && e.kind.has_thumbnail() {
                        if let Some((tex, size)) = self.thumbs.get(&e.path, px, ThumbKind::Thumbnail) {
                            let fit = fit_rect(icon_box.shrink(sp::HALF), size);
                            ui.painter().image(tex, fit, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            ui.painter().rect_stroke(fit, cr(2), Stroke::new(1.0, pal.separator), StrokeKind::Outside);
                            drawn = true;
                        }
                    } else if e.kind.wants_shell_icon() {
                        if let Some((tex, _)) = self.thumbs.get(&e.path, px, ThumbKind::Icon) {
                            let s = (icon * 0.75).round();
                            let ir = Rect::from_center_size(icon_box.center(), vec2(s, s));
                            ui.painter().image(tex, ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            drawn = true;
                        }
                    }
                    if !drawn {
                        let (ic, color) = e.icon(&pal);
                        let s = if e.is_dir { icon } else { (icon * 0.62).round() };
                        icons::paint_centered(ui.painter(), ic, icon_box, s, color);
                    }

                    // Name: two lines, centered; accent pill when selected.
                    let text_rect = Rect::from_min_max(pos2(r.min.x + sp::HALF, icon_box.max.y + sp::HALF), pos2(r.max.x - sp::HALF, r.max.y - sp::HALF));
                    if !self.rename_editor(ui, e, Rect::from_min_size(text_rect.min, vec2(text_rect.width(), 24.0)), true) {
                        let name = e.display_name(self.settings.show_extensions);
                        let color = if hl == Highlight::Active { pal.on_accent } else { pal.text };
                        let mut job = LayoutJob::single_section(
                            name.to_string(),
                            egui::TextFormat { font_id: ty.small(), color, ..Default::default() },
                        );
                        job.wrap = egui::text::TextWrapping { max_width: text_rect.width() - sp::S1, max_rows: 2, break_anywhere: true, overflow_character: Some('…') };
                        job.halign = Align::Center;
                        let g = ui.painter().layout_job(job);
                        let gr = Rect::from_min_size(pos2(text_rect.center().x - g.size().x / 2.0, text_rect.min.y), g.size());
                        if hl == Highlight::Active {
                            ui.painter().rect_filled(gr.expand2(vec2(sp::HALF + 2.0, 1.0)), cr(sp::R_SM + 1), pal.accent);
                        }
                        ui.painter().galley(pos2(text_rect.center().x, gr.min.y), g, color);
                    }
                    self.item_interact(ui, &resp, e, ictx, None);
                }
            }
            let (entries, order) = (ictx.entries, ictx.order);
            let (gx, gy) = (x0 - content_min.x, top - content_min.y);
            self.marquee(
                ui,
                self.pid(("band-grid", ictx.dir)),
                start_band,
                content_min,
                n,
                |i| Rect::from_min_size(pos2(gx + (i % cols) as f32 * (tile.x + gap), gy + (i / cols) as f32 * row_h), tile),
                |i| entries[order[i] as usize].path.clone(),
            );
            if let Some(ci) = cursor_idx {
                let r = Rect::from_min_size(pos2(rect.min.x, top + (ci / cols) as f32 * row_h), vec2(w, tile.y));
                self.scroll_into_view(ui, r);
            }
        });
    }

    // -----------------------------------------------------------------------
    // Columns view (Miller columns)

    fn columns_view(&mut self, ui: &mut Ui, body: Rect, dir: &Path) {
        let pal = self.pal.clone();
        let col_w = self.settings.column_width.clamp(160.0, 480.0);
        let mut chain: Vec<PathBuf> = util::ancestry(dir).into_iter().filter(|p| p.starts_with(&self.p.col_root)).collect();
        if chain.is_empty() {
            chain.push(dir.to_path_buf());
        }
        let n_dir_cols = chain.len();
        // Peek into a single selected folder; preview a single selected file.
        let mut preview_entry = None;
        if self.p.sel.paths().len() == 1 {
            let (entries, _, _, _) = self.listing(dir, true);
            if let Some(e) = self.p.sel.selected_entry(&entries) {
                if e.is_dir {
                    chain.push(e.path.clone());
                } else if self.settings.show_preview {
                    preview_entry = Some(e.clone());
                }
            }
        }
        for p in &chain {
            self.visible_dirs.push(p.clone());
        }
        let show_preview = preview_entry.is_some() || self.editing_preview();
        let preview_w = if show_preview { self.preview_w(body.width()) } else { 0.0 };
        let content_w = chain.len() as f32 * col_w;
        // When the columns overflow, scroll so the newest column (and the
        // preview) is visible, snapping to a column boundary so the leftmost
        // column is never cut in half. The preview absorbs the slack.
        let overflow = content_w + preview_w - body.width();
        let snapped = if overflow > 0.0 {
            ((overflow / col_w).ceil() * col_w).min((chain.len() as f32 - 1.0).max(0.0) * col_w)
        } else {
            0.0
        };
        let total_w = (content_w + preview_w).max(snapped + body.width());

        // Re-scroll only when the chain (or the previewed file) changes, so
        // manual scrolling is preserved otherwise.
        let key_id = self.pid("cols-key");
        // The width is part of the key: splitting or resizing re-aligns too.
        let chain_key = (
            chain.last().cloned(),
            chain.len(),
            preview_entry.as_ref().map(|e| e.path.clone()),
            body.width().round() as i32,
            preview_w.round() as i32,
        );
        let changed = ui.data(|d| d.get_temp::<(Option<PathBuf>, usize, Option<PathBuf>, i32, i32)>(key_id)) != Some(chain_key.clone());
        ui.data_mut(|d| d.insert_temp(key_id, chain_key));

        let mut area = egui::ScrollArea::horizontal().id_salt("columns").auto_shrink([false, false]);
        if changed {
            area = area.horizontal_scroll_offset(snapped);
        }
        area.show_viewport(ui, |ui, _vp| {
            ui.set_min_width(total_w);
            let origin = ui.max_rect().min;
            let h = body.height();
            for (ci, cdir) in chain.iter().enumerate() {
                let r = Rect::from_min_size(origin + vec2(ci as f32 * col_w, 0.0), vec2(col_w, h));
                let is_peek = ci >= n_dir_cols;
                let next_on_path = chain.get(ci + 1).cloned();
                self.column(ui, r, cdir, ci, is_peek, next_on_path.as_deref(), ci + 1 == n_dir_cols);
                widgets::hairline(ui.painter(), r.right_top(), r.right_bottom(), pal.separator);
            }
            // Column-width handles on the separators. When the preview sits at
            // its own width (columns overflow), the last separator resizes the
            // preview instead; otherwise the preview just absorbs the slack.
            let preview_sized = show_preview && total_w - content_w <= preview_w + 1.0;
            let n_cols = chain.len();
            for ci in 0..n_cols {
                if preview_sized && ci + 1 == n_cols {
                    continue;
                }
                let hx = origin.x + (ci + 1) as f32 * col_w;
                let handle = Rect::from_min_max(pos2(hx - 3.0, origin.y), pos2(hx + 3.0, origin.y + h));
                let hr = ui.interact(handle, self.pid(("col-resize", ci)), Sense::drag());
                if hr.hovered() || hr.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if hr.dragged() {
                    // Spread the delta so the grabbed separator follows the mouse.
                    let dx = hr.drag_delta().x / (ci + 1) as f32;
                    self.settings.column_width = (self.settings.column_width + dx).clamp(160.0, 480.0);
                }
                if hr.drag_stopped() {
                    self.settings.column_width = util::snap8(self.settings.column_width);
                }
            }
            if show_preview {
                let pr = Rect::from_min_size(origin + vec2(content_w, 0.0), vec2((total_w - content_w).max(preview_w), h));
                let mut pui = crate::app::child(ui, pr);
                pui.set_clip_rect(pr.intersect(ui.clip_rect()));
                self.preview_pane(&mut pui, pr, preview_entry);
                if preview_sized {
                    self.preview_splitter(ui, pr.min.x, egui::Rangef::new(origin.y, origin.y + h), preview_w, Self::preview_max(body.width()));
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn column(&mut self, ui: &mut Ui, rect: Rect, cdir: &Path, ci: usize, is_peek: bool, next_on_path: Option<&Path>, is_active: bool) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let row_h = self.settings.row_height();
        let (entries, order, loading, error) = self.listing(cdir, is_active);
        let ictx = ItemCtx { entries: &entries, order: &order, dir: Some(cdir), columns: true };
        let mut cui = crate::app::child(ui, rect);
        cui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let n = order.len();
        let cursor_idx = if self.p.scroll_to_cursor && is_active {
            self.p.sel.cursor.as_ref().and_then(|c| order.iter().position(|&i| &entries[i as usize].path == c))
        } else if self.p.scroll_to_cursor {
            next_on_path.and_then(|c| order.iter().position(|&i| entries[i as usize].path == c))
        } else {
            None
        };
        let w = rect.width();
        egui::ScrollArea::vertical().id_salt(("col", cdir)).auto_shrink([false, false]).show_viewport(&mut cui, |ui, vp| {
            let total = n as f32 * row_h + sp::S1 * 2.0;
            ui.set_min_height(total.max(vp.height()));
            let origin = ui.max_rect().min + vec2(0.0, sp::S1);
            let bg_rect = Rect::from_min_size(ui.max_rect().min, vec2(w, total.max(vp.height())));
            let bg = ui.interact(bg_rect, self.pid(("col-bg", cdir)), Sense::click_and_drag());
            self.background_interact(&bg, Some(cdir), true);
            let mut start_band = bg.drag_started_by(egui::PointerButton::Primary);
            let content_min = ui.max_rect().min;

            let first = ((vp.min.y - sp::S1) / row_h).floor().max(0.0) as usize;
            let last = (((vp.max.y - sp::S1) / row_h).ceil().max(0.0) as usize).min(n);
            for vi in first..last {
                let e = &entries[order[vi] as usize];
                let r = Rect::from_min_size(origin + vec2(sp::S1, vi as f32 * row_h), vec2(w - sp::S2, row_h));
                let resp = ui.interact(r, self.pid(("crow", ci, &e.path)), Sense::click_and_drag());
                let hl = if is_active {
                    self.item_highlight(e, true)
                } else if Some(e.path.as_path()) == next_on_path && !is_peek {
                    Highlight::Muted
                } else {
                    Highlight::None
                };
                let drop = e.is_dir && self.drop_target(ui, r, &e.path);
                let (fill, fg, fg2) = self.row_colors(hl);
                let fill = if fill == Color32::TRANSPARENT && (resp.hovered() || drop) { pal.hover } else { fill };
                ui.painter().rect_filled(r, cr(6), fill);
                if drop {
                    ui.painter().rect_stroke(r, cr(6), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                }
                let ir = Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
                self.paint_small_icon(ui, e, ir, hl);
                let name_x = ir.max.x + sp::S1;
                let right = if e.is_dir { r.max.x - sp::S3 } else { r.max.x - sp::S1 };
                let name_rect = Rect::from_min_max(pos2(name_x - sp::HALF, r.min.y + 2.0), pos2(r.max.x - sp::HALF, r.max.y - 2.0));
                let mut grab = name_rect.with_min_x(r.min.x);
                if !self.rename_editor(ui, e, name_rect, false) {
                    let color = if e.hidden && hl != Highlight::Active { fg.gamma_multiply(0.6) } else { fg };
                    let tr = widgets::text_left(ui.painter(), pos2(name_x, r.center().y), e.display_name(self.settings.show_extensions), ty.body(), color, right - name_x);
                    grab = Rect::from_min_max(r.min, pos2(tr.max.x + sp::S1, r.max.y));
                    if e.is_dir {
                        let cr_ = Rect::from_min_size(pos2(r.max.x - sp::S2 - sp::HALF, r.center().y - 6.0), vec2(12.0, 12.0));
                        icons::paint(ui.painter(), Icon::AngleRight, cr_, fg2);
                    }
                }
                start_band |= self.item_interact(ui, &resp, e, &ictx, Some(grab));
            }
            // Rubber band inside this column; it becomes the focused folder.
            if start_band && self.current_dir().as_deref() != Some(cdir) {
                self.actions.push(Action::Focus { dir: cdir.to_path_buf(), item: None });
            }
            self.marquee(
                ui,
                self.pid(("band-col", cdir)),
                start_band,
                content_min,
                n,
                |i| Rect::from_min_size(pos2(sp::S1, sp::S1 + i as f32 * row_h), vec2(w - sp::S2, row_h)),
                |i| entries[order[i] as usize].path.clone(),
            );
            if let Some(ci) = cursor_idx {
                let r = Rect::from_min_size(origin + vec2(0.0, ci as f32 * row_h), vec2(w, row_h));
                self.scroll_into_view(ui, r);
            }
        });
        if n == 0 {
            let msg = if loading { "Carregando…" } else if let Some(e) = &error { e.as_str() } else { "Vazia" };
            ui.painter().text(rect.center_top() + vec2(0.0, sp::S6), Align2::CENTER_CENTER, msg, ty.small(), pal.text_3);
        }
    }

    // -----------------------------------------------------------------------
    // Status bar

    fn status_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let p = ui.painter().clone();
        widgets::hairline(&p, rect.left_top(), rect.right_top(), pal.separator);

        // Right: summary
        let summary = self.status_summary();
        let sr = widgets::text_right(&p, pos2(rect.max.x - sp::S2, rect.center().y), &summary, ty.small(), pal.text_2);
        let mut right_edge = sr.min.x - sp::S2;
        if self.ops_running > 0 || self.overview.measuring().is_some() {
            let spin = Rect::from_center_size(pos2(right_edge - 6.0, rect.center().y), vec2(12.0, 12.0));
            ui.put(spin, egui::Spinner::new().size(12.0).color(pal.text_2));
            right_edge = spin.min.x - sp::S1;
        }

        // Left: breadcrumb
        let segs: Vec<(String, Location)> = match &self.p.loc {
            Location::Dir(d) => util::ancestry(d).into_iter().map(|p| (util::display_name(&p), Location::Dir(p))).collect(),
            Location::Search { root, query } => {
                let mut v: Vec<(String, Location)> = util::ancestry(root).into_iter().map(|p| (util::display_name(&p), Location::Dir(p))).collect();
                v.push((format!("“{query}”"), self.p.loc.clone()));
                v
            }
            other => vec![(other.title(), other.clone())],
        };
        let font = ty.small();
        let widths: Vec<f32> = segs.iter().map(|(s, _)| p.layout_no_wrap(s.clone(), font.clone(), pal.text).size().x).collect();
        let chevron = 12.0 + sp::HALF * 2.0;
        let avail = right_edge - rect.min.x - sp::S2 - 20.0;
        let mut start = 0;
        while start + 1 < segs.len() && widths[start..].iter().sum::<f32>() + chevron * (segs.len() - start) as f32 > avail {
            start += 1;
        }
        let mut x = rect.min.x + sp::S2;
        let y = rect.center().y;
        let root_icon = match &self.p.loc {
            Location::Dir(_) | Location::Search { .. } => Icon::HardDrive,
            Location::Recents => Icon::Clock,
            Location::RecycleBin => Icon::Trash2,
            Location::Overview => Icon::ChartSquare,
        };
        icons::paint(&p, root_icon, Rect::from_min_size(pos2(x, y - 7.0), vec2(14.0, 14.0)), pal.text_2);
        x += 14.0 + sp::S1;
        if start > 0 {
            p.text(pos2(x, y), Align2::LEFT_CENTER, "…", font.clone(), pal.text_3);
            x += 12.0;
            icons::paint(&p, Icon::AngleRight, Rect::from_min_size(pos2(x, y - 5.0), vec2(10.0, 10.0)), pal.text_3);
            x += 10.0 + sp::HALF;
        }
        let last = segs.len().saturating_sub(1);
        for (i, (label, loc)) in segs.iter().enumerate().skip(start) {
            let r = Rect::from_min_size(pos2(x - sp::HALF, y - 10.0), vec2(widths[i] + sp::S1, 20.0));
            let resp = ui.interact(r, self.pid(("crumb", i)), Sense::click());
            if resp.hovered() {
                p.rect_filled(r, cr(sp::R_SM), pal.hover);
            }
            if resp.clicked() {
                self.actions.push(Action::Navigate(loc.clone()));
            }
            if let Location::Dir(d) = loc {
                if self.drag.active && self.drop_target(ui, r, d) {
                    p.rect_stroke(r, cr(sp::R_SM), Stroke::new(1.0, pal.accent), StrokeKind::Inside);
                }
            }
            let color = if i == last { pal.text } else { pal.text_2 };
            p.text(pos2(x, y), Align2::LEFT_CENTER, label, font.clone(), color);
            x += widths[i] + sp::HALF;
            if i != last {
                icons::paint(&p, Icon::AngleRight, Rect::from_min_size(pos2(x, y - 5.0), vec2(10.0, 10.0)), pal.text_3);
                x += 10.0 + sp::HALF;
            }
        }
    }

    fn status_summary(&mut self) -> String {
        if let Some(m) = self.overview.measuring() {
            if self.p.loc == Location::Overview {
                return m;
            }
        }
        let (entries, order) = match &self.p.loc {
            Location::Dir(d) => {
                let d = d.clone();
                let (e, o, _, _) = self.listing(&d, true);
                (e, o)
            }
            Location::Recents => {
                let key = self.order_key(true);
                match &mut self.recents {
                    Some(r) => (r.entries.clone(), r.ordered(&key)),
                    None => return String::new(),
                }
            }
            Location::Search { .. } => {
                let key = self.order_key(false);
                match &mut self.p.search {
                    Some(s) => {
                        let o = s.results.ordered(&key);
                        let mut t = format!("{} encontrados", o.len());
                        if s.indexed.load(std::sync::atomic::Ordering::Relaxed) {
                            t.push_str(" · índice");
                        }
                        if !s.done {
                            t.push_str(" · buscando…");
                        }
                        return t;
                    }
                    None => return String::new(),
                }
            }
            Location::RecycleBin => {
                let key = self.order_key(true);
                match &mut self.recycle_list {
                    Some(r) => (r.entries.clone(), r.ordered(&key)),
                    None => return String::new(),
                }
            }
            Location::Overview => return String::new(),
        };
        let total = order.len();
        let mut s = if self.p.sel.paths().is_empty() {
            util::format_count(total, "item", "itens")
        } else {
            let bytes: u64 = self.p.sel.selected_bytes(&entries);
            let n = self.p.sel.paths().len();
            if bytes > 0 { format!("{n} de {total} selecionado(s), {}", util::format_size(bytes)) } else { format!("{n} de {total} selecionado(s)") }
        };
        if let Some(dir) = self.current_dir() {
            let drives = self.drives.lock().unwrap();
            if let Some(d) = drives.iter().find(|d| dir.starts_with(&d.root)) {
                if d.total > 0 {
                    s.push_str(&format!(" · {} livres", util::format_size(d.free)));
                }
            }
        }
        if self.ops_running > 0 {
            s = format!("Operação em andamento… · {s}");
        }
        s
    }
}

/// Fit an image of `size` inside `bounds`, keeping aspect ratio.
pub fn fit_rect(bounds: Rect, size: egui::Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return bounds;
    }
    let s = (bounds.width() / size.x).min(bounds.height() / size.y);
    Rect::from_center_size(bounds.center(), size * s)
}

#[allow(clippy::too_many_arguments)]
pub fn item_menu(ui: &mut Ui, pal: &Palette, ty: Type, e: &Entry, sel_count: usize, favorite: bool, other_pane: bool, recents: bool, acts: &mut Vec<Action>) {
    widgets::prepare_menu(ui);
    let single = sel_count <= 1;
    let mi = |ui: &mut Ui, ic: Icon, label: &str, sc: &str| widgets::menu_item(ui, pal, ty, Some(ic.into()), label, sc, false).clicked();
    if single {
        if mi(ui, if e.is_dir { Icon::FolderOpen } else { Icon::ArrowUpRightSquare }, "Abrir", "Enter") {
            acts.push(Action::OpenEntry(e.path.clone(), e.is_dir));
        }
        if !e.is_dir && mi(ui, Icon::Layers, "Abrir com…", "") {
            acts.push(Action::OpenWith(e.path.clone()));
        }
        if !e.is_dir && let Some(conversion) = crate::convert::submenu(ui, pal, ty, &e.path, e.kind, &e.ext) {
            acts.push(Action::Convert(conversion));
        }
        if e.is_dir && mi(ui, Icon::Plus, "Abrir em nova aba", "Clique do meio") {
            acts.push(Action::NewTab(Location::Dir(e.path.clone())));
        }
        if e.is_dir && mi(ui, Icon::TerminalSquare, "Abrir no Terminal", "") {
            acts.push(Action::Terminal(e.path.clone()));
        }
        widgets::menu_separator(ui, pal);
    }
    if mi(ui, Icon::Scissors, "Recortar", "Ctrl+X") {
        acts.push(Action::Cut);
    }
    if mi(ui, Icon::Copy, "Copiar", "Ctrl+C") {
        acts.push(Action::Copy);
    }
    if e.is_dir && single && shell::clipboard_has_files() && mi(ui, Icon::Clipboard, "Colar nesta pasta", "") {
        acts.push(Action::Paste(e.path.clone()));
    }
    if single && mi(ui, Icon::Edit2, "Renomear", "F2") {
        acts.push(Action::StartRename(e.path.clone()));
    }
    if mi(ui, Icon::Link, "Copiar caminho", "") {
        acts.push(Action::CopyPath);
    }
    if other_pane {
        widgets::menu_separator(ui, pal);
        if mi(ui, Icon::Copy3, "Copiar para o outro painel", "Shift+F5") {
            acts.push(Action::ToOtherPane(false));
        }
        if mi(ui, Icon::RowHorizontal, "Mover para o outro painel", "Shift+F6") {
            acts.push(Action::ToOtherPane(true));
        }
    }
    widgets::menu_separator(ui, pal);
    if single && e.is_dir {
        if favorite {
            if mi(ui, Icon::Pin, "Desafixar da barra lateral", "") {
                acts.push(Action::RemoveFavorite(e.path.clone()));
            }
        } else if mi(ui, Icon::Pin, "Fixar na barra lateral", "") {
            acts.push(Action::AddFavorite(e.path.clone()));
        }
    }
    if single && crate::archive::is_archive(&e.path) {
        if mi(ui, Icon::FileZip, "Extrair aqui", "Duplo clique") {
            acts.push(Action::Extract { archive: e.path.clone(), dest: None });
        }
        if mi(ui, Icon::FolderOpen, "Extrair para…", "") {
            acts.push(Action::ExtractTo(e.path.clone()));
        }
    }
    if mi(ui, Icon::FileZip, "Compactar em .zip", "") {
        acts.push(Action::Compress);
    }
    if mi(ui, Icon::Airdrop, "Enviar pela rede local…", "") {
        acts.push(Action::LanShareSelection);
    }
    if recents {
        if mi(ui, Icon::X, "Remover dos recentes", "") {
            acts.push(Action::RemoveFromRecents);
        }
    }
    if single && mi(ui, Icon::Export, "Mostrar no Explorador", "") {
        acts.push(Action::ShowInExplorer(e.path.clone()));
    }
    if mi(ui, Icon::InfoCircle, "Propriedades", "Alt+Enter") {
        acts.push(Action::Properties(e.path.clone()));
    }
    widgets::menu_separator(ui, pal);
    if widgets::menu_item(ui, pal, ty, Some(Icon::Trash2.into()), "Mover para a Lixeira", "Del", true).clicked() {
        acts.push(Action::Delete(false));
    }
}

/// Right-click on a deleted item.
pub fn recycle_item_menu(ui: &mut Ui, pal: &Palette, ty: Type, e: &Entry, sel_count: usize, acts: &mut Vec<Action>) {
    widgets::prepare_menu(ui);
    let mi = |ui: &mut Ui, ic: Icon, label: &str, sc: &str| widgets::menu_item(ui, pal, ty, Some(ic.into()), label, sc, false).clicked();
    let label = if sel_count > 1 { format!("Restaurar {sel_count} itens") } else { "Restaurar".to_string() };
    if mi(ui, Icon::Refresh, &label, "") {
        acts.push(Action::Restore { all: false });
    }
    if mi(ui, Icon::InfoCircle, "Propriedades", "Alt+Enter") {
        acts.push(Action::Properties(e.path.clone()));
    }
    widgets::menu_separator(ui, pal);
    if widgets::menu_item(ui, pal, ty, Some(Icon::Trash2.into()), "Excluir permanentemente", "Del", true).clicked() {
        acts.push(Action::AskPurge);
    }
}

/// Right-click on empty space in the Recycle Bin.
pub fn recycle_bg_menu(ui: &mut Ui, pal: &Palette, ty: Type, has_items: bool, acts: &mut Vec<Action>) {
    widgets::prepare_menu(ui);
    if widgets::menu_item(ui, pal, ty, Some(Icon::Refresh.into()), "Atualizar", "F5", false).clicked() {
        acts.push(Action::Refresh);
    }
    if has_items {
        if widgets::menu_item(ui, pal, ty, Some(Icon::Refresh.into()), "Restaurar todos os itens", "", false).clicked() {
            acts.push(Action::Restore { all: true });
        }
        widgets::menu_separator(ui, pal);
        if widgets::menu_item(ui, pal, ty, Some(Icon::Trash2.into()), "Esvaziar Lixeira…", "", true).clicked() {
            acts.push(Action::AskEmptyRecycleBin);
        }
    }
}

/// Right-click on empty space in Recentes (and the sidebar's Recentes row).
pub fn recents_menu(ui: &mut Ui, pal: &Palette, ty: Type, acts: &mut Vec<Action>) {
    widgets::prepare_menu(ui);
    if widgets::menu_item(ui, pal, ty, Some(Icon::Refresh.into()), "Atualizar", "F5", false).clicked() {
        acts.push(Action::Refresh);
    }
    widgets::menu_separator(ui, pal);
    if widgets::menu_item(ui, pal, ty, Some(Icon::Brush.into()), "Limpar recentes…", "", true).clicked() {
        acts.push(Action::AskClearRecents);
    }
}

pub fn background_menu(ui: &mut Ui, pal: &Palette, ty: Type, dir: &Path, acts: &mut Vec<Action>) {
    widgets::prepare_menu(ui);
    let mi = |ui: &mut Ui, ic: Icon, label: &str, sc: &str| widgets::menu_item(ui, pal, ty, Some(ic.into()), label, sc, false).clicked();
    if mi(ui, Icon::FolderAdd, "Nova pasta", "Ctrl+Shift+N") {
        acts.push(Action::NewFolder(dir.to_path_buf()));
    }
    if mi(ui, Icon::FilePlus, "Novo arquivo de texto", "") {
        acts.push(Action::NewFile(dir.to_path_buf()));
    }
    if shell::clipboard_has_files() && mi(ui, Icon::Clipboard, "Colar", "Ctrl+V") {
        acts.push(Action::Paste(dir.to_path_buf()));
    }
    widgets::menu_separator(ui, pal);
    if mi(ui, Icon::TerminalSquare, "Abrir no Terminal", "") {
        acts.push(Action::Terminal(dir.to_path_buf()));
    }
    if mi(ui, Icon::Export, "Abrir no Explorador", "") {
        acts.push(Action::ShowInExplorer(dir.to_path_buf()));
    }
    if mi(ui, Icon::Link, "Copiar caminho", "") {
        acts.push(Action::CopyPath);
    }
    widgets::menu_separator(ui, pal);
    if mi(ui, Icon::Refresh, "Atualizar", "F5") {
        acts.push(Action::Refresh);
    }
    if mi(ui, Icon::InfoCircle, "Propriedades", "") {
        acts.push(Action::Properties(dir.to_path_buf()));
    }
}

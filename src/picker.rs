//! The app's own "choose a folder" dialog (instead of the Windows one), which
//! also picks files (several, with checkboxes) when that's what is needed.

use crate::app::App;
use crate::icons::{self, Icon};
use crate::theme::sp;
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Id, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};
use std::path::{Path, PathBuf};

/// What the chosen folder is for.
pub enum PickFor {
    Extract(PathBuf),
    /// Some entries of an archive (paths inside it).
    ExtractItems(PathBuf, Vec<String>),
    /// Folder LAN transfers are saved to (reopens the LAN panel).
    LanDest,
    /// Files/folders to share on the local network (reopens the LAN panel).
    LanShare,
    /// Pick one image for the pinned folder at this path.
    PinImage(PathBuf),
}

impl PickFor {
    fn reopens_lan(&self) -> bool {
        matches!(self, PickFor::LanDest | PickFor::LanShare)
    }
}

/// A row of the listing.
struct Item {
    name: String,
    path: PathBuf,
    dir: bool,
    size: u64,
    icon: icons::Ico,
    color: Color32,
}

pub struct FolderPick {
    title: String,
    ok: String,
    for_: PickFor,
    /// Folder being browsed; empty = "Este Computador" (the drives).
    cur: PathBuf,
    sel: Option<PathBuf>,
    path_text: String,
    /// New folder being named: (path, name).
    naming: Option<(PathBuf, String)>,
    focus_name: bool,
    /// Picking files (with checkboxes) instead of one folder.
    files: bool,
    /// Checked files/folders, in the order they were checked (kept across folders).
    picked: Vec<PathBuf>,
}

impl FolderPick {
    pub fn new(title: &str, ok: &str, start: PathBuf, for_: PickFor) -> Self {
        let path_text = start.display().to_string();
        let files = matches!(for_, PickFor::LanShare);
        FolderPick { title: title.into(), ok: ok.into(), for_, cur: start, sel: None, path_text, naming: None, focus_name: false, files, picked: Vec::new() }
    }

    fn go(&mut self, p: PathBuf) {
        self.path_text = p.display().to_string();
        self.cur = p;
        self.sel = None;
        self.naming = None;
    }

    fn toggle(&mut self, p: &Path) {
        match self.picked.iter().position(|q| q == p) {
            Some(i) => {
                self.picked.remove(i);
            }
            None => self.picked.push(p.to_path_buf()),
        }
    }

    fn dest(&self) -> Option<PathBuf> {
        if matches!(self.for_, PickFor::PinImage(_)) {
            return self.sel.clone().filter(|p| crate::custom_icon::supported(p));
        }
        self.sel.clone().or_else(|| (!self.cur.as_os_str().is_empty()).then(|| self.cur.clone()))
    }
}

fn unique_new_folder(dir: &Path) -> PathBuf {
    let first = dir.join("Nova pasta");
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("Nova pasta ({n})"))).find(|p| !p.exists()).unwrap()
}

impl App {
    pub fn pick_folder_for(&mut self, title: &str, ok: &str, start: PathBuf, for_: PickFor) {
        self.folder_pick = Some(FolderPick::new(title, ok, start, for_));
    }

    pub fn folder_picker(&mut self, ctx: &egui::Context) {
        let Some(mut fp) = self.folder_pick.take() else { return };
        let (pal, ty) = (self.pal.clone(), self.ty);
        if !fp.cur.as_os_str().is_empty() {
            self.ensure_dir(&fp.cur.clone());
        }
        let image = matches!(fp.for_, PickFor::PinImage(_));
        let mut close = false;
        let mut confirm = false;
        let mut go: Option<PathBuf> = None;
        let mut make_folder = false;
        let mut finish_name = false;

        // Places column.
        let kf = self.places.clone();
        let mut places: Vec<(Icon, String, PathBuf)> = vec![(Icon::Home, util::display_name(&kf.home), kf.home.clone())];
        for (p, icon, label) in [
            (kf.desktop.clone(), Icon::Monitor, "Área de Trabalho"),
            (kf.documents.clone(), Icon::DocumentText, "Documentos"),
            (kf.downloads.clone(), Icon::Download, "Downloads"),
            (kf.pictures.clone(), Icon::Gallery, "Imagens"),
        ] {
            if let Some(p) = p {
                places.push((icon, label.to_string(), p));
            }
        }
        for f in &self.settings.favorites {
            if !places.iter().any(|(_, _, p)| p == f) {
                places.push((self.pin_icon(f), util::display_name(f), f.clone()));
            }
        }
        let drives = self.drives.lock().unwrap().clone();
        let drive_rows: Vec<(Icon, String, PathBuf)> = drives.iter().map(|d| (Icon::HardDrive, d.title(), d.root.clone())).collect();

        // Folders (and, when picking files, files) in the current one.
        let drive_item = |name: String, path: PathBuf| Item { name, path, dir: true, size: 0, icon: Icon::HardDrive.into(), color: pal.text_2 };
        let (mut folders, loading, error): (Vec<Item>, bool, Option<String>) = if fp.cur.as_os_str().is_empty() {
            (drives.iter().map(|d| drive_item(d.title(), d.root.clone())).collect(), false, None)
        } else {
            match self.dirs.get(&fp.cur) {
                Some(d) => {
                    let mut v: Vec<Item> = d
                        .entries
                        .iter()
                        .filter(|e| (e.is_dir || fp.files || (image && crate::custom_icon::supported(&e.path)))
                            && e.visible(self.settings.show_hidden, self.settings.hide_protected))
                        .map(|e| {
                            let (icon, color) = if e.is_dir { (Icon::FolderFilled.into(), pal.folder) } else { e.icon(&pal) };
                            Item { name: e.name.clone(), path: e.path.clone(), dir: e.is_dir, size: e.size, icon, color }
                        })
                        .collect();
                    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                    (v, d.loading && d.entries.is_empty(), d.error.clone())
                }
                None => (Vec::new(), true, None),
            }
        };

        // A folder just made shows up before the listing refresh does.
        if let Some((p, _)) = &fp.naming {
            if !folders.iter().any(|it| &it.path == p) {
                folders.push(Item { name: util::display_name(p), path: p.clone(), dir: true, size: 0, icon: Icon::FolderFilled.into(), color: pal.folder });
            }
        }

        let modal = egui::Modal::new(Id::unique("nx-folder-pick"))
            .backdrop_color(Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
            .frame(
                egui::Frame::new()
                    .fill(pal.elevated)
                    .corner_radius(cr(sp::R_XL))
                    .inner_margin(sp::S3 as i8)
                    .stroke(Stroke::new(1.0, pal.elevated_border)),
            )
            .show(ctx, |ui| {
                let screen = ui.ctx().content_rect();
                let w = 680.0_f32.min(screen.width() - sp::S6);
                let list_h = 340.0_f32.min(screen.height() - 260.0).max(160.0);
                ui.set_width(w);
                ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);

                // Title
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&fp.title).font(ty.title()).color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, &pal, Icon::X, "Fechar (Esc)", false).clicked() {
                            close = true;
                        }
                    });
                });

                // Up + path
                ui.horizontal(|ui| {
                    let up = if fp.cur.as_os_str().is_empty() {
                        None
                    } else {
                        Some(fp.cur.parent().map(Path::to_path_buf).unwrap_or_default())
                    };
                    if widgets::icon_button_sized(ui, &pal, Icon::ArrowUp, "Pasta acima", false, up.is_some()).clicked() {
                        go = up;
                    }
                    let edit = egui::TextEdit::singleline(&mut fp.path_text)
                        .font(ty.body())
                        .text_color(pal.text)
                        .background_color(pal.input_bg)
                        .hint_text("Este Computador")
                        .margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
                        .desired_width(ui.available_width());
                    let r = ui.add(edit);
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let p = PathBuf::from(fp.path_text.trim());
                        if p.is_dir() {
                            go = Some(p);
                        } else if image && crate::custom_icon::supported(&p) && p.is_file() {
                            fp.sel = Some(p);
                            confirm = true;
                        } else {
                            fp.path_text = fp.cur.display().to_string();
                        }
                    }
                });

                // Places | folders
                ui.horizontal_top(|ui| {
                    let side_w = 180.0;
                    let (side, _) = ui.allocate_exact_size(vec2(side_w, list_h), Sense::hover());
                    let mut sui = crate::app::child(ui, side);
                    egui::ScrollArea::vertical().id_salt("pick-places").auto_shrink([false, false]).show(&mut sui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let mut row = |ui: &mut egui::Ui, icon: Icon, label: &str, path: &PathBuf| {
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), sp::SIDEBAR_ROW_H), Sense::click());
                            let on = &fp.cur == path;
                            let fill = if on { pal.selection_muted } else if resp.hovered() { pal.hover } else { Color32::TRANSPARENT };
                            ui.painter().rect_filled(r, cr(sp::R_MD), fill);
                            let ir = Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
                            if !self.paint_custom(ui, path, ir) {
                                icons::paint(ui.painter(), icon, ir, if on { pal.text } else { pal.text_2 });
                            }
                            widgets::text_left(ui.painter(), pos2(ir.max.x + sp::S1, r.center().y), label, ty.body(), pal.text, r.max.x - ir.max.x - sp::S2);
                            if resp.clicked() {
                                go = Some(path.clone());
                            }
                        };
                        for (icon, label, path) in &places {
                            row(ui, *icon, label, path);
                        }
                        ui.add_space(sp::S1);
                        row(ui, Icon::Computer, "Este Computador", &PathBuf::new());
                        for (icon, label, path) in &drive_rows {
                            row(ui, *icon, label, path);
                        }
                    });

                    let (list, _) = ui.allocate_exact_size(vec2(ui.available_width(), list_h), Sense::hover());
                    ui.painter().rect_filled(list, cr(sp::R_MD), pal.content_bg);
                    ui.painter().rect_stroke(list, cr(sp::R_MD), Stroke::new(1.0, pal.content_border), egui::StrokeKind::Inside);
                    let inner = list.shrink(sp::HALF);
                    let mut lui = crate::app::child(ui, inner);
                    if loading {
                        lui.put(Rect::from_center_size(inner.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                    } else if let Some(e) = &error {
                        lui.painter().text(inner.center(), Align2::CENTER_CENTER, e, ty.small(), pal.text_3);
                    } else if folders.is_empty() && fp.naming.is_none() {
                        let msg = if image { "Nenhuma imagem compatível" } else if fp.files { "Pasta vazia" } else { "Nenhuma subpasta" };
                        lui.painter().text(inner.center(), Align2::CENTER_CENTER, msg, ty.small(), pal.text_3);
                    }
                    egui::ScrollArea::vertical().id_salt(("pick-list", fp.cur.clone())).auto_shrink([false, false]).show(&mut lui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let row_h = sp::SIDEBAR_ROW_H;
                        let mut toggle: Option<PathBuf> = None;
                        for it in &folders {
                            let (name, path) = (&it.name, &it.path);
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                            let naming_this = fp.naming.as_ref().is_some_and(|(p, _)| p == path);
                            if fp.files {
                                // Checkbox list: the box (or a file's row) checks, a folder's row opens it.
                                let checked = fp.picked.contains(path);
                                let fill = if checked { pal.accent_soft } else if resp.hovered() { pal.hover } else { Color32::TRANSPARENT };
                                ui.painter().rect_filled(r, cr(sp::R_SM), fill);
                                let is_drive = fp.cur.as_os_str().is_empty();
                                let cb = Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(14.0, 14.0));
                                if !is_drive {
                                    if checked {
                                        ui.painter().rect_filled(cb, cr(3), pal.accent);
                                        icons::paint_centered(ui.painter(), Icon::Check, cb, 12.0, Color32::WHITE);
                                    } else {
                                        let hot = resp.hovered();
                                        ui.painter().rect_stroke(cb, cr(3), Stroke::new(1.0, if hot { pal.text_2 } else { pal.text_3 }), egui::StrokeKind::Inside);
                                    }
                                }
                                let ix = if is_drive { r.min.x + sp::S1 } else { r.min.x + 30.0 };
                                let ir = Rect::from_min_size(pos2(ix, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
                                icons::paint(ui.painter(), it.icon, ir, it.color);
                                let tx = ir.max.x + sp::S1;
                                let right = if it.dir {
                                    let ar = Rect::from_center_size(pos2(r.max.x - sp::S2, r.center().y), vec2(12.0, 12.0));
                                    icons::paint(ui.painter(), Icon::AngleRight, ar, pal.text_3);
                                    ar.min.x
                                } else {
                                    widgets::text_right(ui.painter(), pos2(r.max.x - sp::S1, r.center().y), &util::format_size(it.size), ty.small(), pal.text_3).min.x
                                };
                                widgets::text_left(ui.painter(), pos2(tx, r.center().y), name, ty.body(), pal.text, right - tx - sp::S2);
                                if resp.clicked() {
                                    let on_box = resp.interact_pointer_pos().is_some_and(|p| p.x < r.min.x + 28.0);
                                    if it.dir && (is_drive || !on_box) {
                                        go = Some(path.clone());
                                    } else {
                                        toggle = Some(path.clone());
                                    }
                                }
                                continue;
                            }
                            let on = fp.sel.as_ref() == Some(path);
                            let fill = if on { pal.accent } else if resp.hovered() { pal.hover } else { Color32::TRANSPARENT };
                            ui.painter().rect_filled(r, cr(sp::R_SM), fill);
                            let ir = Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(sp::ICON, sp::ICON));
                            let thumb = if image && !it.dir && ui.is_rect_visible(r) {
                                self.thumbs.get(path, 48, crate::thumbs::ThumbKind::Thumbnail)
                            } else {
                                None
                            };
                            if let Some((tex, size)) = thumb {
                                let bounds = Rect::from_center_size(ir.center(), vec2(sp::S3, sp::S3));
                                ui.painter().image(tex, crate::views::fit_rect(bounds, size), Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);
                            } else {
                                icons::paint(ui.painter(), it.icon, ir, if on { Color32::WHITE } else { it.color });
                            }
                            let tx = ir.max.x + sp::S1;
                            if naming_this {
                                let tr = Rect::from_min_max(pos2(tx, r.min.y + 2.0), pos2(r.max.x - sp::S1, r.max.y - 2.0));
                                let mut nui = crate::app::child(ui, tr);
                                if let Some((_, text)) = &mut fp.naming {
                                    let e = nui.add(
                                        egui::TextEdit::singleline(text)
                                            .font(ty.body())
                                            .text_color(pal.text)
                                            .background_color(pal.input_bg)
                                            .margin(egui::Margin::symmetric(sp::HALF as i8, 2))
                                            .desired_width(tr.width()),
                                    );
                                    if fp.focus_name {
                                        fp.focus_name = false;
                                        e.request_focus();
                                    }
                                    if e.lost_focus() {
                                        finish_name = true;
                                    }
                                }
                            } else {
                                widgets::text_left(ui.painter(), pos2(tx, r.center().y), name, ty.body(), if on { Color32::WHITE } else { pal.text }, r.max.x - tx - sp::S1);
                            }
                            if image && !it.dir && resp.clicked() {
                                fp.sel = Some(path.clone());
                                confirm = resp.double_clicked();
                            } else if resp.double_clicked() || (image && it.dir && resp.clicked()) {
                                go = Some(path.clone());
                            } else if resp.clicked() {
                                fp.sel = Some(path.clone());
                            }
                        }
                        if let Some(p) = toggle {
                            fp.toggle(&p);
                        }
                    });
                });

                // Destination + buttons
                let dest = if fp.files { (!fp.picked.is_empty()).then(PathBuf::new) } else { fp.dest() };
                let dest_text = if image {
                    dest.as_deref().map(util::display_name).unwrap_or_else(|| "ICO, PNG, SVG, JPG, JPEG, BMP ou GIF".into())
                } else if fp.files {
                    let n = fp.picked.len();
                    match n {
                        0 => "Marque os arquivos ou pastas que quer compartilhar".to_string(),
                        _ => {
                            let size: u64 = fp.picked.iter().filter_map(|p| std::fs::metadata(p).ok()).filter(|m| m.is_file()).map(|m| m.len()).sum();
                            let dirs = fp.picked.iter().filter(|p| p.is_dir()).count();
                            let mut t = util::format_count(n, "item marcado", "itens marcados");
                            if size > 0 {
                                t.push_str(&format!(" · {}", util::format_size(size)));
                            }
                            if dirs > 0 {
                                t.push_str(if dirs == 1 { " · a pasta vai com tudo que tem dentro" } else { " · as pastas vão com tudo que têm dentro" });
                            }
                            t
                        }
                    }
                } else {
                    match &dest {
                        Some(d) => format!("Destino: {}", d.display()),
                        None => "Escolha uma pasta".to_string(),
                    }
                };
                let w = ui.available_width();
                let (r, _) = ui.allocate_exact_size(vec2(w, 18.0), Sense::hover());
                widgets::text_left(ui.painter(), r.left_center(), &dest_text, ty.small(), pal.text_2, w);
                ui.add_space(sp::HALF);
                ui.horizontal(|ui| {
                    if fp.files {
                        if !fp.picked.is_empty() && widgets::button(ui, &pal, ty, "Desmarcar tudo", false, false).clicked() {
                            fp.picked.clear();
                        }
                    } else if !image {
                        let can_make = !fp.cur.as_os_str().is_empty() && fp.naming.is_none();
                        if ui.add_enabled_ui(can_make, |ui| widgets::button(ui, &pal, ty, "Nova pasta", false, false)).inner.clicked() {
                            make_folder = true;
                        }
                    }
                    let ok = if fp.files && !fp.picked.is_empty() { format!("{} ({})", fp.ok, fp.picked.len()) } else { fp.ok.clone() };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled_ui(dest.is_some(), |ui| widgets::button(ui, &pal, ty, &ok, true, false)).inner.clicked() {
                            confirm = true;
                        }
                        if widgets::button(ui, &pal, ty, "Cancelar", false, false).clicked() {
                            close = true;
                        }
                    });
                });
                if go.is_none() && fp.naming.is_none() && !ui.ctx().egui_wants_keyboard_input() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    if dest.is_some() {
                        confirm = true;
                    }
                }
            });
        if modal.should_close() && fp.naming.is_none() {
            close = true;
        }

        if finish_name {
            if let Some((path, name)) = fp.naming.take() {
                let name = name.trim().to_string();
                let ok_name = !name.is_empty() && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']);
                if ok_name && path.file_name().is_some_and(|n| n.to_string_lossy() != name) {
                    let target = fp.cur.join(&name);
                    if target.exists() {
                        self.toast(format!("Já existe um item chamado “{name}”"), true);
                    } else if std::fs::rename(&path, &target).is_ok() {
                        fp.sel = Some(target);
                    }
                }
                self.refresh_dir(&fp.cur.clone());
            }
        }
        if make_folder {
            let p = unique_new_folder(&fp.cur);
            match std::fs::create_dir(&p) {
                Ok(()) => {
                    self.refresh_dir(&fp.cur.clone());
                    fp.naming = Some((p.clone(), util::display_name(&p)));
                    fp.focus_name = true;
                    fp.sel = Some(p);
                }
                Err(e) => self.toast(crate::fsmodel::io_message(&e), true),
            }
        }
        if let Some(p) = go {
            fp.go(p);
        }
        if confirm && fp.files {
            if matches!(fp.for_, PickFor::LanShare) {
                self.lan.add_shared(&fp.picked);
                self.lan_open = true;
            }
            return;
        }
        if confirm {
            if let Some(dest) = fp.dest() {
                match fp.for_ {
                    PickFor::Extract(archive) => self.extract(archive, Some(dest)),
                    PickFor::ExtractItems(archive, items) => self.extract_items(archive, items, dest),
                    PickFor::LanDest => {
                        self.settings.lan_dest = Some(dest);
                        self.lan_open = true;
                    }
                    PickFor::PinImage(ref path) => match crate::custom_icon::load(&dest) {
                        Ok(data) => {
                            self.settings.pin_icons.insert(path.display().to_string(), data);
                        }
                        Err(msg) => {
                            self.toast(msg, true);
                            self.folder_pick = Some(fp);
                        }
                    },
                    PickFor::LanShare => {}
                }
            }
            return;
        }
        if !close {
            self.folder_pick = Some(fp);
        } else if let PickFor::PinImage(path) = fp.for_ {
            self.icon_pick = Some(path);
        } else if fp.for_.reopens_lan() {
            self.lan_open = true;
        }
    }
}

#[test]
fn pin_image_requires_a_supported_file_and_resets_on_navigation() {
    let mut fp = FolderPick::new("Escolher imagem", "Usar imagem", "pics".into(), PickFor::PinImage("pin".into()));
    assert!(fp.dest().is_none());
    fp.sel = Some("pics/test.txt".into());
    assert!(fp.dest().is_none());
    for ext in ["ICO", "png", "Svg", "jpg", "JPEG", "bmp", "gif"] {
        fp.sel = Some(format!("pics/test.{ext}").into());
        assert_eq!(fp.dest(), fp.sel);
    }
    fp.go("other".into());
    assert!(fp.dest().is_none());
}

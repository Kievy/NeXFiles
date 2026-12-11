//! NeXFiles' own Properties window (files, folders, selections, drives and
//! Recycle Bin items). Folder sizes are counted in the background.

use crate::app::App;
use crate::fsmodel::Entry;
use crate::icons::{self, Icon};
use crate::shell;
use crate::theme::sp;
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Color32, Id, Key, Modifiers, Sense, Stroke, vec2};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

#[derive(Default)]
pub struct Stats {
    pub bytes: AtomicU64,
    pub alloc: AtomicU64,
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub done: AtomicBool,
    pub cancel: AtomicBool,
}

pub struct Props {
    paths: Vec<PathBuf>,
    /// The single item shown (None for a selection of several).
    entry: Option<Entry>,
    name: String,
    readonly: bool,
    hidden: bool,
    orig: (String, bool, bool),
    stats: Arc<Stats>,
    /// Recycle Bin item: original location and deletion time.
    recycle: Option<(PathBuf, Option<SystemTime>)>,
    drive: Option<(shell::Drive, Option<String>)>,
    opens_with: Option<String>,
    accessed: Option<SystemTime>,
    focus: bool,
}

impl Drop for Props {
    fn drop(&mut self) {
        self.stats.cancel.store(true, Ordering::Relaxed);
    }
}

const REPARSE: u32 = 0x400;

/// Count sizes under `paths` (skips junctions/symlinks, like Explorer).
fn measure(paths: Vec<PathBuf>, cluster: u64, st: Arc<Stats>, ctx: egui::Context) {
    let round = |n: u64| n.div_ceil(cluster) * cluster;
    let mut stack = Vec::new();
    for p in paths {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => stack.push(p),
            Ok(m) => {
                st.files.fetch_add(1, Ordering::Relaxed);
                st.bytes.fetch_add(m.len(), Ordering::Relaxed);
                st.alloc.fetch_add(round(m.len()), Ordering::Relaxed);
            }
            Err(_) => {}
        }
    }
    let mut last = std::time::Instant::now();
    while let Some(d) = stack.pop() {
        if st.cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.file_attributes() & REPARSE != 0 && m.is_dir() {
                st.dirs.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if m.is_dir() {
                st.dirs.fetch_add(1, Ordering::Relaxed);
                stack.push(e.path());
            } else {
                st.files.fetch_add(1, Ordering::Relaxed);
                st.bytes.fetch_add(m.len(), Ordering::Relaxed);
                st.alloc.fetch_add(round(m.len()), Ordering::Relaxed);
            }
        }
        if last.elapsed().as_millis() > 150 {
            last = std::time::Instant::now();
            ctx.request_repaint();
        }
    }
    st.done.store(true, Ordering::Release);
    ctx.request_repaint();
}

impl Props {
    pub fn open(
        paths: Vec<PathBuf>,
        entry: Option<Entry>,
        recycle: Option<(PathBuf, Option<SystemTime>)>,
        drive: Option<shell::Drive>,
        ctx: &egui::Context,
    ) -> Props {
        let single = paths.len() == 1;
        let entry = if single { entry.or_else(|| Entry::from_path(&paths[0])) } else { None };
        let name = match (&recycle, &drive, &entry) {
            (Some((orig, _)), _, _) => util::display_name(orig),
            (_, Some(d), _) => d.title(),
            (_, _, Some(e)) => e.name.clone(),
            _ => util::format_count(paths.len(), "item", "itens"),
        };
        let readonly = !paths.is_empty() && paths.iter().all(|p| shell::is_readonly(p));
        let hidden = !paths.is_empty() && paths.iter().all(|p| shell::is_hidden(p));
        let stats = Arc::new(Stats::default());
        if drive.is_none() {
            let cluster = paths.first().map(|p| shell::cluster_size(p)).unwrap_or(4096);
            let (p2, st, c2) = (paths.clone(), stats.clone(), ctx.clone());
            std::thread::Builder::new().name("props-size".into()).spawn(move || measure(p2, cluster, st, c2)).ok();
        } else {
            stats.done.store(true, Ordering::Relaxed);
        }
        let opens_with = entry.as_ref().filter(|e| !e.is_dir).and_then(|e| shell::opens_with(&e.ext));
        let accessed = if single { std::fs::metadata(&paths[0]).and_then(|m| m.accessed()).ok() } else { None };
        let drive = drive.map(|d| {
            let fs = shell::filesystem(&d.root);
            (d, fs)
        });
        Props {
            orig: (name.clone(), readonly, hidden),
            paths,
            entry,
            name,
            readonly,
            hidden,
            stats,
            recycle,
            drive,
            opens_with,
            accessed,
            focus: true,
        }
    }

    fn can_rename(&self) -> bool {
        self.entry.is_some() && self.recycle.is_none() && self.drive.is_none()
    }

    fn type_label(&self) -> String {
        if let Some((d, _)) = &self.drive {
            return match d.kind {
                shell::DriveKind::Fixed => "Disco local".into(),
                shell::DriveKind::Removable => "Unidade removível".into(),
                shell::DriveKind::Network => "Unidade de rede".into(),
                shell::DriveKind::Optical => "Unidade óptica".into(),
                shell::DriveKind::Other => "Unidade".into(),
            };
        }
        match &self.entry {
            Some(e) => e.kind_label(),
            None => "Vários itens".into(),
        }
    }

    fn location(&self) -> Option<String> {
        if let Some((orig, _)) = &self.recycle {
            return orig.parent().map(|p| p.display().to_string());
        }
        let first = self.paths.first()?.parent()?;
        self.paths.iter().all(|p| p.parent() == Some(first)).then(|| first.display().to_string())
    }
}

fn size_text(n: u64) -> String {
    if n < 1024 { util::format_count(n as usize, "byte", "bytes") } else { format!("{} ({} bytes)", util::format_size(n), util::group_digits(n as usize)) }
}

impl App {
    pub fn open_properties(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if paths.is_empty() {
            return;
        }
        let ctx = ctx.clone();
        // A drive root shows the drive's capacity instead of a folder walk.
        let drive = if paths.len() == 1 {
            self.drives.lock().unwrap().iter().find(|d| d.root == paths[0]).cloned()
        } else {
            None
        };
        let recycle = if paths.len() == 1 { self.recycle_items.get(&paths[0]).map(|i| (i.original.clone(), i.deleted)) } else { None };
        let entry = if paths.len() == 1 { self.find_entry(&paths[0]) } else { None };
        self.props = Some(Props::open(paths, entry, recycle, drive, &ctx));
    }

    pub fn properties_window(&mut self, ctx: &egui::Context) {
        let Some(mut pr) = self.props.take() else { return };
        let (pal, ty) = (self.pal.clone(), self.ty);
        let mut close = false;
        let mut apply = false;
        let mut advanced = false;
        let modal = egui::Modal::new(Id::unique("nx-properties"))
            .backdrop_color(Color32::from_black_alpha(if pal.dark { 110 } else { 60 }))
            .frame(
                egui::Frame::new()
                    .fill(pal.elevated)
                    .corner_radius(cr(sp::R_XL))
                    .inner_margin(sp::S3 as i8)
                    .stroke(Stroke::new(1.0, pal.elevated_border)),
            )
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.spacing_mut().item_spacing = vec2(sp::S1, sp::S1);

                // Header: icon + name
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(sp::S5, sp::S5), Sense::hover());
                    let (ic, col) = if pr.drive.is_some() {
                        (Icon::HardDriveFilled.into(), pal.text_2)
                    } else {
                        match &pr.entry {
                            Some(e) => e.icon(&pal),
                            None => (Icon::Copy.into(), pal.text_2),
                        }
                    };
                    icons::paint(ui.painter(), ic, r, col);
                    ui.add_space(sp::S1);
                    if pr.can_rename() {
                        let edit = egui::TextEdit::singleline(&mut pr.name)
                            .font(ty.body())
                            .text_color(pal.text)
                            .background_color(pal.input_bg)
                            .margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
                            .desired_width(ui.available_width());
                        let resp = ui.add(edit);
                        if pr.focus {
                            pr.focus = false;
                            resp.request_focus();
                        }
                    } else {
                        ui.label(egui::RichText::new(&pr.name).font(ty.title()).color(pal.text));
                    }
                });
                ui.add_space(sp::HALF);
                sep(ui, &pal);

                let row = |ui: &mut egui::Ui, label: &str, value: &str| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(128.0, 20.0), Sense::hover());
                        ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, label, ty.body(), pal.text_2);
                        ui.add(egui::Label::new(egui::RichText::new(value).font(ty.body()).color(pal.text)).wrap());
                    });
                };

                row(ui, "Tipo:", &pr.type_label());
                if let Some(app) = &pr.opens_with {
                    row(ui, "Abre com:", app);
                }
                if let Some((d, fs)) = &pr.drive {
                    if let Some(fs) = fs {
                        row(ui, "Sistema de arquivos:", fs);
                    }
                    sep(ui, &pal);
                    let used = d.total.saturating_sub(d.free);
                    row(ui, "Espaço usado:", &size_text(used));
                    row(ui, "Espaço livre:", &size_text(d.free));
                    row(ui, "Capacidade:", &size_text(d.total));
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
                    widgets::usage_bar(ui.painter(), r, d.used_fraction(), &pal, d.used_fraction() > 0.92);
                } else {
                    if let Some(loc) = pr.location() {
                        row(ui, if pr.recycle.is_some() { "Local original:" } else { "Local:" }, &loc);
                    }
                    let st = &pr.stats;
                    let done = st.done.load(Ordering::Acquire);
                    let more = if done { "" } else { " …" };
                    row(ui, "Tamanho:", &format!("{}{more}", size_text(st.bytes.load(Ordering::Relaxed))));
                    row(ui, "Tamanho em disco:", &format!("{}{more}", size_text(st.alloc.load(Ordering::Relaxed))));
                    let (files, dirs) = (st.files.load(Ordering::Relaxed), st.dirs.load(Ordering::Relaxed));
                    let several_or_dir = pr.paths.len() > 1 || pr.entry.as_ref().is_some_and(|e| e.is_dir);
                    if several_or_dir {
                        row(
                            ui,
                            "Contém:",
                            &format!(
                                "{}, {}{more}",
                                util::format_count(files as usize, "arquivo", "arquivos"),
                                util::format_count(dirs as usize, "pasta", "pastas")
                            ),
                        );
                    }
                    if !done {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                    }
                    sep(ui, &pal);
                    if let Some((_, deleted)) = &pr.recycle {
                        if let Some(t) = deleted {
                            row(ui, "Excluído em:", &util::format_date_long(*t));
                        }
                    }
                    if let Some(e) = &pr.entry {
                        if let Some(t) = e.created {
                            row(ui, "Criado em:", &util::format_date_long(t));
                        }
                        if let Some(t) = e.modified {
                            row(ui, "Modificado em:", &util::format_date_long(t));
                        }
                        if let Some(t) = pr.accessed {
                            row(ui, "Acessado em:", &util::format_date_long(t));
                        }
                    }
                    if pr.recycle.is_none() {
                        sep(ui, &pal);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(128.0, 20.0), Sense::hover());
                            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, "Atributos:", ty.body(), pal.text_2);
                            let any_file = pr.paths.iter().any(|p| !p.is_dir());
                            if any_file {
                                checkbox(ui, &pal, ty, "Somente leitura", &mut pr.readonly);
                                ui.add_space(sp::S2);
                            }
                            checkbox(ui, &pal, ty, "Oculto", &mut pr.hidden);
                        });
                    }
                }

                ui.add_space(sp::S2);
                ui.horizontal(|ui| {
                    if pr.paths.len() == 1 && widgets::button(ui, &pal, ty, "Avançado…", false, false).on_hover_text("Propriedades do Windows (segurança, versões anteriores…)").clicked() {
                        advanced = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::button(ui, &pal, ty, "OK", true, false).clicked() {
                            apply = true;
                        }
                        if widgets::button(ui, &pal, ty, "Cancelar", false, false).clicked() {
                            close = true;
                        }
                    });
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                    apply = true;
                }
            });
        if modal.should_close() && !apply {
            close = true;
        }
        if advanced {
            if let Err(e) = shell::properties(self.hwnd, &pr.paths[0]) {
                self.toast(e, true);
            }
        }
        if apply {
            self.apply_properties(&pr);
            return;
        }
        if !close {
            self.props = Some(pr);
        }
    }

    fn apply_properties(&mut self, pr: &Props) {
        let mut errors = Vec::new();
        let mut paths = pr.paths.clone();
        if pr.can_rename() && pr.name.trim() != pr.orig.0 {
            let new_name = pr.name.trim();
            let p = &pr.paths[0];
            if new_name.is_empty() || new_name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
                errors.push("O nome não pode conter \\ / : * ? \" < > |".to_string());
            } else if let Some(parent) = p.parent() {
                let target = parent.join(new_name);
                if target.exists() && !target.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy()) {
                    errors.push(format!("Já existe um item chamado “{new_name}”"));
                } else {
                    match std::fs::rename(p, &target) {
                        Ok(()) => {
                            paths = vec![target.clone()];
                            self.p.sel.only(&target);
                        }
                        Err(e) => errors.push(crate::fsmodel::io_message(&e)),
                    }
                }
            }
        }
        if pr.recycle.is_none() && pr.drive.is_none() {
            for p in &paths {
                if pr.readonly != pr.orig.1 && !p.is_dir() {
                    if let Err(e) = shell::set_readonly(p, pr.readonly) {
                        errors.push(e);
                    }
                }
                if pr.hidden != pr.orig.2 && !shell::set_hidden(p, pr.hidden) {
                    errors.push(format!("Não foi possível alterar “{}”", util::display_name(p)));
                }
            }
        }
        let mut parents: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        parents.dedup();
        for d in parents {
            self.refresh_dir(&d);
        }
        if let Some(e) = errors.first() {
            self.toast(e.clone(), true);
        }
    }

    /// The listed entry for `path`, if any view has it.
    fn find_entry(&self, path: &Path) -> Option<Entry> {
        let in_dir = path.parent().and_then(|d| self.dirs.get(d)).and_then(|d| d.entries.iter().find(|e| e.path == path).cloned());
        in_dir
            .or_else(|| self.recycle_list.as_ref().and_then(|r| r.entries.iter().find(|e| e.path == path).cloned()))
            .or_else(|| self.recents.as_ref().and_then(|r| r.entries.iter().find(|e| e.path == path).cloned()))
    }
}

fn sep(ui: &mut egui::Ui, pal: &crate::theme::Palette) {
    ui.add_space(sp::HALF);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    widgets::hairline(ui.painter(), r.left_center(), r.right_center(), pal.separator);
    ui.add_space(sp::HALF);
}

/// Rounded checkbox with a label.
pub fn checkbox(ui: &mut egui::Ui, pal: &crate::theme::Palette, ty: crate::theme::Type, label: &str, on: &mut bool) -> egui::Response {
    let font = ty.body();
    let tw = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x;
    let (rect, mut resp) = ui.allocate_exact_size(vec2(16.0 + sp::S1 + tw, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let b = egui::Rect::from_min_size(egui::pos2(rect.min.x, rect.center().y - 8.0), vec2(16.0, 16.0));
    if *on {
        ui.painter().rect_filled(b, cr(4), pal.accent);
        icons::paint(ui.painter(), Icon::Check, b.shrink(2.0), Color32::WHITE);
    } else {
        let stroke = if resp.hovered() { pal.text_2 } else { pal.text_3 };
        ui.painter().rect_stroke(b, cr(4), Stroke::new(1.5, stroke), egui::StrokeKind::Inside);
    }
    ui.painter().text(egui::pos2(b.max.x + sp::S1, rect.center().y), egui::Align2::LEFT_CENTER, label, font, pal.text);
    resp
}

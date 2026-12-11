//! "Visão geral": where the system drive's space goes, plus quick cleanups.

use crate::app::{Action, App, Location};
use crate::icons::{self, Icon};
use crate::shell::{self, Drive, KnownFolders};
use crate::theme::sp;
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Rect, Sense, Ui, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Category {
    pub name: &'static str,
    pub color: Color32,
    pub path: Option<PathBuf>,
    pub size: u64,
    pub done: bool,
    /// Largest direct children (path, size, is_dir).
    pub top: Vec<(PathBuf, u64, bool)>,
}

#[derive(Default)]
struct Shared {
    cats: Vec<Category>,
    measuring: Option<String>,
    recycle: (u64, u64),
    temp: u64,
    drive: Option<Drive>,
    done: bool,
}

#[derive(Default)]
pub struct Overview {
    started: bool,
    pub stale: bool,
    shared: Arc<Mutex<Shared>>,
    selected: usize,
}

const FREEABLE: usize = 0;

fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn temp_items() -> Vec<PathBuf> {
    std::fs::read_dir(std::env::temp_dir()).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// Recursive size, skipping links/junctions. Reports progress through `tick`.
fn dir_size(path: &Path, tick: &mut dyn FnMut(u64)) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut since = 0u64;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for de in rd.flatten() {
            let Ok(ft) = de.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(de.path());
            } else if let Ok(md) = de.metadata() {
                total += md.len();
                since += 1;
                if since >= 4000 {
                    since = 0;
                    tick(total);
                }
            }
        }
    }
    total
}

impl Overview {
    pub fn ensure_started(&mut self, kf: &KnownFolders, drives: Vec<Drive>, ctx: egui::Context) {
        if !self.started || self.stale {
            self.restart(kf, drives, ctx);
        }
    }

    pub fn restart(&mut self, kf: &KnownFolders, drives: Vec<Drive>, ctx: egui::Context) {
        self.started = true;
        self.stale = false;
        let sys = kf.home.components().next().map(|c| PathBuf::from(format!("{}\\", c.as_os_str().to_string_lossy())));
        let drive = drives.into_iter().find(|d| Some(&d.root) == sys.as_ref());
        let appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let cats = vec![
            Category { name: "Pode ser liberado", color: c(0x3D, 0xD6, 0x8C), path: None, size: 0, done: false, top: vec![] },
            Category { name: "Área de Trabalho", color: c(0xE8, 0xC1, 0x4A), path: kf.desktop.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Documentos", color: c(0x6C, 0x8C, 0xF0), path: kf.documents.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Downloads", color: c(0xA8, 0x7A, 0xF0), path: kf.downloads.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Imagens", color: c(0xF0, 0x6A, 0x9A), path: kf.pictures.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Vídeos", color: c(0xF0, 0x8C, 0x4A), path: kf.videos.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Músicas", color: c(0x4A, 0xC8, 0xD8), path: kf.music.clone(), size: 0, done: false, top: vec![] },
            Category { name: "Dados de apps", color: c(0xC8, 0x6A, 0xD8), path: appdata, size: 0, done: false, top: vec![] },
        ];
        let shared = Arc::new(Mutex::new(Shared { cats: cats.clone(), drive, ..Default::default() }));
        self.shared = shared.clone();
        std::thread::spawn(move || {
            let recycle = shell::recycle_bin_info();
            let tmp = std::env::temp_dir();
            let temp = dir_size(&tmp, &mut |_| {});
            {
                let mut s = shared.lock().unwrap();
                s.recycle = recycle;
                s.temp = temp;
                s.cats[FREEABLE].size = recycle.0 + temp;
                s.cats[FREEABLE].done = true;
            }
            ctx.request_repaint();
            for (i, cat) in cats.iter().enumerate().skip(1) {
                let Some(root) = &cat.path else {
                    shared.lock().unwrap().cats[i].done = true;
                    continue;
                };
                shared.lock().unwrap().measuring = Some(format!("Medindo {}…", cat.name));
                ctx.request_repaint();
                let mut children: Vec<(PathBuf, u64, bool)> = Vec::new();
                let mut base = 0u64;
                if let Ok(rd) = std::fs::read_dir(root) {
                    for de in rd.flatten() {
                        let Ok(ft) = de.file_type() else { continue };
                        if ft.is_symlink() {
                            continue;
                        }
                        let size = if ft.is_dir() {
                            let sh = shared.clone();
                            let ctx2 = ctx.clone();
                            let b = base;
                            dir_size(&de.path(), &mut |t| {
                                sh.lock().unwrap().cats[i].size = b + t;
                                ctx2.request_repaint();
                            })
                        } else {
                            de.metadata().map(|m| m.len()).unwrap_or(0)
                        };
                        base += size;
                        children.push((de.path(), size, ft.is_dir()));
                        shared.lock().unwrap().cats[i].size = base;
                    }
                }
                children.sort_by(|a, b| b.1.cmp(&a.1));
                children.truncate(8);
                let mut s = shared.lock().unwrap();
                s.cats[i].size = base;
                s.cats[i].top = children;
                s.cats[i].done = true;
                drop(s);
                ctx.request_repaint();
            }
            let mut s = shared.lock().unwrap();
            s.measuring = None;
            s.done = true;
            ctx.request_repaint();
        });
    }

    pub fn pump(&mut self) {}

    pub fn measuring(&self) -> Option<String> {
        if !self.started {
            return None;
        }
        self.shared.lock().ok()?.measuring.clone()
    }
}

impl App {
    pub fn overview_page(&mut self, ui: &mut Ui, rect: Rect) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let (cats, drive, recycle, temp, done) = {
            let s = self.overview.shared.lock().unwrap();
            (s.cats.clone(), s.drive.clone(), s.recycle, s.temp, s.done)
        };
        let inner = rect.shrink2(vec2(sp::S2, sp::S2));
        let p = ui.painter().clone();
        let mut y = inner.min.y;

        // Header: "94,4 GB livres de 494 GB em Disco Local (C:)"
        let (total, free, title) = match &drive {
            Some(d) => (d.total, d.free, d.title()),
            None => (0, 0, "Disco do sistema".into()),
        };
        let head = p.text(pos2(inner.min.x, y), Align2::LEFT_TOP, format!("{} livres", util::format_size(free)), ty.heading(), pal.text);
        p.text(
            pos2(head.max.x + sp::S1, head.max.y - 3.0),
            Align2::LEFT_BOTTOM,
            format!("de {} em {}", util::format_size(total), title),
            ty.small(),
            pal.text_2,
        );
        y = head.max.y + sp::S2;

        // Stacked usage bar
        let bar = Rect::from_min_size(pos2(inner.min.x, y), vec2(inner.width(), sp::S1 + 2.0));
        p.rect_filled(bar, cr(5), pal.track);
        if total > 0 {
            let used = total.saturating_sub(free);
            let known: u64 = cats.iter().map(|c| c.size).sum();
            let other = used.saturating_sub(known);
            let mut x = bar.min.x;
            let segs: Vec<(u64, Color32)> = cats.iter().map(|c| (c.size, c.color)).chain(std::iter::once((other, pal.text_3))).collect();
            let clip = p.with_clip_rect(bar);
            for (i, (size, color)) in segs.iter().enumerate() {
                let w = bar.width() * (*size as f32 / total as f32);
                if w < 0.5 {
                    continue;
                }
                let r = Rect::from_min_size(pos2(x, bar.min.y), vec2(w, bar.height()));
                let rad = if i == 0 || x <= bar.min.x + 0.5 { cr(5) } else { cr(0) };
                clip.rect_filled(r, rad, *color);
                x += w;
            }
        }
        y = bar.max.y + sp::S3;

        // Two columns
        let left = Rect::from_min_max(pos2(inner.min.x, y), pos2(inner.min.x + 256.0, inner.max.y));
        let right = Rect::from_min_max(pos2(left.max.x + sp::S3, y), inner.max);
        widgets::hairline(&p, pos2(left.max.x + sp::S1 + 4.0, y), pos2(left.max.x + sp::S1 + 4.0, inner.max.y), pal.separator);

        // Category list
        let mut ly = left.min.y;
        p.text(pos2(left.min.x + sp::S1, ly + 12.0), Align2::LEFT_CENTER, title.clone(), ty.caption_strong(), pal.text_3);
        ly += sp::S3 + sp::HALF;
        let used = total.saturating_sub(free);
        let known: u64 = cats.iter().map(|c| c.size).sum();
        let mut rows: Vec<(String, Color32, u64, bool)> = cats.iter().map(|c| (c.name.to_string(), c.color, c.size, c.done)).collect();
        rows.push(("Outros".into(), pal.text_3, used.saturating_sub(known), done));
        for (i, (name, color, size, cat_done)) in rows.iter().enumerate() {
            let r = Rect::from_min_size(pos2(left.min.x, ly), vec2(left.width(), sp::S4));
            let resp = ui.interact(r, self.pid(("ov-cat", i)), Sense::click());
            let sel = self.overview.selected == i;
            let fill = if sel { pal.selection_muted } else if resp.hovered() { pal.hover } else { Color32::TRANSPARENT };
            p.rect_filled(r, cr(6), fill);
            p.circle_filled(pos2(r.min.x + sp::S2, r.center().y), 4.0, *color);
            widgets::text_left(&p, pos2(r.min.x + sp::S3 + sp::HALF, r.center().y), name, ty.body(), pal.text, r.width() - 120.0);
            let label = if *cat_done || *size > 0 { util::format_size(*size) } else { "…".into() };
            widgets::text_right(&p, pos2(r.max.x - sp::S1, r.center().y), &label, ty.small(), if *cat_done { pal.text_2 } else { pal.text_3 });
            if resp.clicked() {
                self.overview.selected = i;
            }
            ly += sp::S4;
        }

        // Other drives
        ly += sp::S2;
        let drives = self.drives.lock().unwrap().clone();
        let others: Vec<&Drive> = drives.iter().filter(|d| Some(&d.root) != drive.as_ref().map(|x| &x.root)).collect();
        if !others.is_empty() {
            p.text(pos2(left.min.x + sp::S1, ly + 12.0), Align2::LEFT_CENTER, "Outros locais", ty.caption_strong(), pal.text_3);
            ly += sp::S3 + sp::HALF;
            for (i, d) in others.iter().enumerate() {
                if ly + sp::S6 > left.max.y {
                    break;
                }
                let r = Rect::from_min_size(pos2(left.min.x, ly), vec2(left.width(), sp::S6));
                let resp = ui.interact(r, self.pid(("ov-drive", i)), Sense::click());
                if resp.hovered() {
                    p.rect_filled(r, cr(6), pal.hover);
                }
                icons::paint(&p, Icon::HardDrive, Rect::from_min_size(pos2(r.min.x + sp::S1, r.min.y + sp::S1 + 2.0), vec2(16.0, 16.0)), pal.text_2);
                widgets::text_left(&p, pos2(r.min.x + sp::S4, r.min.y + sp::S2 + 2.0), &d.title(), ty.body(), pal.text, r.width() - 120.0);
                let info = if d.total > 0 { format!("{} livres", util::format_size(d.free)) } else { "Sem mídia".into() };
                widgets::text_right(&p, pos2(r.max.x - sp::S1, r.min.y + sp::S2 + 2.0), &info, ty.small(), pal.text_2);
                if d.total > 0 {
                    let br = Rect::from_min_size(pos2(r.min.x + sp::S4, r.max.y - sp::S1 - sp::HALF), vec2(r.width() - sp::S5, 4.0));
                    widgets::usage_bar(&p, br, d.used_fraction(), &pal, d.used_fraction() > 0.92);
                }
                if resp.clicked() {
                    self.actions.push(Action::Navigate(Location::Dir(d.root.clone())));
                }
                ly += sp::S6;
            }
        }

        // Detail panel
        let sel = self.overview.selected.min(rows.len() - 1);
        let (name, color, size, _) = rows[sel].clone();
        let mut ry = right.min.y;
        p.circle_filled(pos2(right.min.x + 4.0, ry + 12.0), 4.0, color);
        p.text(pos2(right.min.x + sp::S2, ry + 12.0), Align2::LEFT_CENTER, &name, ty.title(), pal.text);
        let pct = if total > 0 { format!("{:.1}% do disco", size as f64 / total as f64 * 100.0).replace('.', ",") } else { String::new() };
        widgets::text_right(&p, pos2(right.max.x, ry + 12.0), &format!("{} · {pct}", util::format_size(size)), ty.small(), pal.text_2);
        ry += sp::S4;

        let mut dui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(right.min.x, ry), right.max)));
        dui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if sel == FREEABLE {
            dui.label(egui::RichText::new("O que a Lixeira e os arquivos temporários devolvem. Cada limpeza passa pela Lixeira primeiro.").font(ty.small()).color(pal.text_2));
            dui.add_space(sp::S2);
            self.suggestion(&mut dui, Icon::Trash2, "Esvaziar a Lixeira", &format!("{} na Lixeira", util::format_count(recycle.1 as usize, "item", "itens")), recycle.0, "Esvaziar", Action::AskEmptyRecycleBin);
            self.suggestion(&mut dui, Icon::Magicpen, "Limpar arquivos temporários", "Os programas recriam o que precisarem.", temp, "Mover para a Lixeira", Action::AskCleanTemp);
        } else if sel == rows.len() - 1 {
            dui.label(egui::RichText::new("Sistema, programas instalados e arquivos fora das pastas pessoais.").font(ty.small()).color(pal.text_2));
        } else if let Some(cat) = cats.get(sel) {
            if let Some(path) = &cat.path {
                let path = path.clone();
                dui.horizontal(|ui| {
                    if widgets::pill_button(ui, &pal, ty, "Abrir pasta").clicked() {
                        self.actions.push(Action::Navigate(Location::Dir(path.clone())));
                    }
                });
                dui.add_space(sp::S2);
                if !cat.done {
                    dui.label(egui::RichText::new("Medindo…").font(ty.small()).color(pal.text_3));
                }
                let max = cat.top.first().map(|t| t.1).unwrap_or(1).max(1);
                for (i, (p2, s, is_dir)) in cat.top.iter().enumerate() {
                    let w = dui.available_width();
                    let (r, resp) = dui.allocate_exact_size(vec2(w, sp::S5), Sense::click());
                    if resp.hovered() {
                        dui.painter().rect_filled(r, cr(6), pal.hover);
                    }
                    let ic = if *is_dir { Icon::FolderFilled } else { Icon::Document };
                    let icol = if *is_dir { pal.folder } else { pal.text_2 };
                    icons::paint(dui.painter(), ic, Rect::from_min_size(pos2(r.min.x + sp::S1, r.min.y + sp::S1), vec2(16.0, 16.0)), icol);
                    widgets::text_left(dui.painter(), pos2(r.min.x + sp::S4, r.min.y + sp::S2), &util::display_name(p2), ty.body(), pal.text, w - 160.0);
                    widgets::text_right(dui.painter(), pos2(r.max.x - sp::S1, r.min.y + sp::S2), &util::format_size(*s), ty.small(), pal.text_2);
                    let br = Rect::from_min_size(pos2(r.min.x + sp::S4, r.max.y - sp::S1), vec2((w - sp::S5) * (*s as f32 / max as f32).max(0.01), 3.0));
                    dui.painter().rect_filled(br, cr(2), cat.color.gamma_multiply(0.8));
                    if resp.clicked() {
                        let parent = p2.parent().map(Path::to_path_buf).unwrap_or_default();
                        if *is_dir {
                            self.actions.push(Action::Navigate(Location::Dir(p2.clone())));
                        } else {
                            self.actions.push(Action::Navigate(Location::Dir(parent)));
                        }
                    }
                    let _ = i;
                }
            } else {
                dui.label(egui::RichText::new("Pasta não encontrada neste computador.").font(ty.small()).color(pal.text_3));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn suggestion(&mut self, ui: &mut Ui, icon: Icon, title: &str, desc: &str, size: u64, button: &str, action: Action) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, sp::S6), Sense::hover());
        let p = ui.painter().clone();
        icons::paint(&p, icon, Rect::from_min_size(pos2(r.min.x, r.min.y + sp::S1 + 2.0), vec2(16.0, 16.0)), pal.accent);
        widgets::text_left(&p, pos2(r.min.x + sp::S3, r.min.y + sp::S2), title, ty.body(), pal.text, w - 280.0);
        widgets::text_left(&p, pos2(r.min.x + sp::S3, r.min.y + sp::S4 + 2.0), desc, ty.caption(), pal.text_3, w - 280.0);
        let br = Rect::from_min_max(pos2(r.max.x - 240.0, r.min.y), r.max);
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(br).layout(egui::Layout::right_to_left(egui::Align::Center)));
        bui.spacing_mut().item_spacing.x = sp::S2;
        if widgets::pill_button(&mut bui, &pal, ty, button).clicked() {
            self.actions.push(action);
        }
        bui.label(egui::RichText::new(util::format_size(size)).font(ty.small()).color(pal.text_2));
    }
}

//! Preview pane: image/video thumbnails, highlighted code/text, and details.

use crate::app::{Action, App};
use crate::fsmodel::{Entry, Kind, lang_of};
use crate::highlight;
use crate::icons::{self, Icon};
use crate::theme::sp;
use crate::thumbs::{ThumbKind, bucket};
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Galley, Rect, Sense, Ui, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

const MAX_BYTES: usize = 192 * 1024;
const MAX_LINES: usize = 1500;

pub struct TextData {
    pub text: String,
    pub lines: usize,
    pub truncated: bool,
}

pub enum TextState {
    Loading,
    Ready(Arc<TextData>),
    Binary,
    Failed,
}

pub struct Preview {
    pub ctx: egui::Context,
    text_path: Option<PathBuf>,
    text: Option<TextState>,
    rx: Option<Receiver<(PathBuf, TextState)>>,
    galley_key: Option<(PathBuf, u32, bool, u32)>,
    galley: Option<(Arc<Galley>, Arc<Galley>)>,
    dims: Option<(PathBuf, Option<(usize, usize)>)>,
}

impl Preview {
    pub fn new(ctx: egui::Context) -> Self {
        Self { ctx, text_path: None, text: None, rx: None, galley_key: None, galley: None, dims: None }
    }

    /// Drop the loaded text and layouts (reloaded when shown again).
    pub fn trim(&mut self) {
        self.text_path = None;
        self.text = None;
        self.rx = None;
        self.invalidate_layout();
    }

    pub fn invalidate_layout(&mut self) {
        self.galley_key = None;
        self.galley = None;
    }

    pub fn pump(&mut self) {
        if let Some(rx) = &self.rx {
            if let Ok((p, st)) = rx.try_recv() {
                if Some(&p) == self.text_path.as_ref() {
                    self.text = Some(st);
                }
                self.rx = None;
            }
        }
    }

    fn request_text(&mut self, path: &Path) {
        if self.text_path.as_deref() == Some(path) {
            return;
        }
        self.text_path = Some(path.to_path_buf());
        self.text = Some(TextState::Loading);
        self.invalidate_layout();
        let (tx, rx) = channel();
        let p = path.to_path_buf();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let st = load_text(&p);
            let _ = tx.send((p, st));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    fn dims(&mut self, path: &Path) -> Option<(usize, usize)> {
        if self.dims.as_ref().map(|d| d.0.as_path()) != Some(path) {
            let d = imagesize::size(path).ok().map(|s| (s.width, s.height));
            self.dims = Some((path.to_path_buf(), d));
        }
        self.dims.as_ref().and_then(|d| d.1)
    }
}

fn load_text(path: &Path) -> TextState {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return TextState::Failed };
    let mut buf = Vec::with_capacity(16 * 1024);
    if f.by_ref().take(MAX_BYTES as u64 + 1).read_to_end(&mut buf).is_err() {
        return TextState::Failed;
    }
    let truncated_bytes = buf.len() > MAX_BYTES;
    buf.truncate(MAX_BYTES);
    // UTF-16 with BOM
    let text = if buf.starts_with(&[0xFF, 0xFE]) {
        let u: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        if buf.iter().take(8192).any(|&b| b == 0) {
            return TextState::Binary;
        }
        let b = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
        String::from_utf8_lossy(b).into_owned()
    };
    let text = text.replace("\r\n", "\n").replace('\t', "    ");
    let total_lines = text.lines().count();
    let (text, truncated_lines) = if total_lines > MAX_LINES {
        let end = text.match_indices('\n').nth(MAX_LINES - 1).map(|(i, _)| i).unwrap_or(text.len());
        (text[..end].to_string(), true)
    } else {
        (text, false)
    };
    let lines = text.lines().count().max(1);
    TextState::Ready(Arc::new(TextData { text, lines, truncated: truncated_bytes || truncated_lines }))
}

fn is_textual(e: &Entry) -> bool {
    matches!(e.kind, Kind::Code | Kind::Text) || (e.kind == Kind::Other && e.size < 512 * 1024 && e.ext.is_empty())
}

impl App {
    pub fn preview_pane(&mut self, ui: &mut Ui, rect: Rect, target: Option<Entry>) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let Some(e) = target else {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Nada selecionado", ty.body(), pal.text_3);
            return;
        };
        let inner = rect.shrink(sp::S2);
        let ppp = ui.ctx().pixels_per_point();
        let w = inner.width();
        let mut y = inner.min.y;

        let code = self.settings.preview_code && !e.is_dir && is_textual(&e) && e.size > 0;
        let thumb = !e.is_dir
            && ((e.kind == Kind::Image && self.settings.preview_images)
                || (e.kind == Kind::Video && self.settings.preview_videos)
                || e.kind == Kind::Pdf
                || e.kind == Kind::Font);

        // --- Visual
        if code {
            self.preview.request_text(&e.path);
            let h = (inner.height() * 0.58).clamp(160.0, 640.0);
            let box_rect = Rect::from_min_size(pos2(inner.min.x, y), vec2(w, h));
            self.code_box(ui, box_rect, &e);
            y = box_rect.max.y + sp::S2;
        } else {
            // Images and videos fill the pane's width (and grow with it);
            // icons stay a square in the middle.
            let box_h = (inner.height() * 0.55).max(120.0);
            let side = w.min(box_h).min(360.0);
            let box_rect = if thumb {
                Rect::from_min_size(pos2(inner.min.x, y + sp::S1), vec2(w, box_h.min(w * 1.25)))
            } else {
                Rect::from_min_size(pos2(inner.center().x - side / 2.0, y + sp::S1), vec2(side, side))
            };
            let mut drawn = false;
            let mut bottom = box_rect.max.y;
            if thumb {
                let px = bucket(box_rect.width().max(box_rect.height()) * ppp);
                if let Some((tex, size)) = self.thumbs.get_or_nearest(&e.path, px, ThumbKind::Thumbnail) {
                    // Top-aligned so the details sit right under the picture.
                    let fit = crate::views::fit_rect(box_rect, size);
                    let fit = fit.translate(vec2(0.0, box_rect.min.y - fit.min.y));
                    bottom = fit.max.y;
                    ui.painter().image(tex, fit, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    drawn = true;
                    if e.kind == Kind::Video {
                        let c = fit.center();
                        ui.painter().circle_filled(c, 20.0, Color32::from_black_alpha(140));
                        icons::paint_centered(ui.painter(), Icon::ArrowRight, Rect::from_center_size(c, vec2(20.0, 20.0)), 18.0, Color32::WHITE);
                    }
                } else if !self.thumbs.is_failed(&e.path, px, ThumbKind::Thumbnail) {
                    ui.put(Rect::from_center_size(box_rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                    drawn = true;
                }
            } else if e.kind.wants_shell_icon() {
                if let Some((tex, _)) = self.thumbs.get(&e.path, bucket(96.0 * ppp), ThumbKind::Icon) {
                    ui.painter().image(tex, Rect::from_center_size(box_rect.center(), vec2(96.0, 96.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    drawn = true;
                }
            }
            if !drawn {
                let (ic, color) = e.icon(&pal);
                let s = if e.is_dir { side * 0.6 } else { side * 0.42 };
                icons::paint_centered(ui.painter(), ic, box_rect, s.min(128.0), color);
            }
            y = bottom + sp::S2;
        }

        // --- Title
        let mut job = egui::text::LayoutJob::single_section(e.name.clone(), egui::TextFormat { font_id: ty.title(), color: pal.text, ..Default::default() });
        job.wrap = egui::text::TextWrapping { max_width: w, max_rows: 3, break_anywhere: true, overflow_character: Some('…') };
        job.halign = if code { egui::Align::Min } else { egui::Align::Center };
        let g = ui.painter().layout_job(job);
        let gx = if code { inner.min.x } else { inner.center().x };
        let gh = g.size().y;
        ui.painter().galley(pos2(gx, y), g, pal.text);
        y += gh + sp::HALF;
        let sub = if e.is_dir {
            let n = self.dirs.get(&e.path).filter(|d| !d.loading || !d.entries.is_empty()).map(|d| d.entries.iter().filter(|x| self.settings.show_hidden || !x.hidden).count());
            match n {
                Some(n) => format!("Pasta · {}", util::format_count(n, "item", "itens")),
                None => "Pasta".into(),
            }
        } else {
            format!("{} · {}", e.kind_label(), util::format_size(e.size))
        };
        let anchor = if code { Align2::LEFT_TOP } else { Align2::CENTER_TOP };
        ui.painter().text(pos2(gx, y), anchor, sub, ty.small(), pal.text_2);
        y += sp::S3 + sp::S1;
        if e.is_dir {
            self.ensure_dir(&e.path);
        }

        // --- Info rows
        let mut rows: Vec<(&str, String)> = Vec::new();
        if !e.is_dir {
            rows.push(("Tamanho", format!("{} ({} bytes)", util::format_size(e.size), group_digits(e.size))));
        }
        // In the Recycle Bin the entry's path is the hidden `$R…` file; show where it came from.
        let binned = self.recycle_items.get(&e.path).map(|it| it.original.clone());
        if let Some(orig) = &binned {
            if let Some(t) = e.modified {
                rows.push(("Excluído em", util::format_date_long(t)));
            }
            rows.push(("Local original", orig.parent().map(|p| p.display().to_string()).unwrap_or_default()));
        } else {
            if let Some(t) = e.created {
                rows.push(("Criado", util::format_date_long(t)));
            }
            if let Some(t) = e.modified {
                rows.push(("Modificado", util::format_date_long(t)));
            }
        }
        if e.kind == Kind::Image {
            if let Some((iw, ih)) = self.preview.dims(&e.path) {
                rows.push(("Dimensões", format!("{iw} × {ih}")));
            }
        }
        if code {
            if let Some(TextState::Ready(t)) = &self.preview.text {
                let lang = lang_of(&e.ext).unwrap_or("texto");
                rows.push(("Linhas", format!("{}{}", t.lines, if t.truncated { "+" } else { "" })));
                rows.push(("Linguagem", lang.to_string()));
            }
        }
        if binned.is_none() {
            rows.push(("Local", e.path.parent().map(|p| p.display().to_string()).unwrap_or_default()));
        }

        let row_h = sp::S3;
        for (k, v) in rows {
            if y + row_h > inner.max.y - sp::S5 {
                break;
            }
            ui.painter().text(pos2(inner.min.x, y + row_h / 2.0), Align2::LEFT_CENTER, k, ty.small(), pal.text_3);
            let vx = inner.min.x + 96.0;
            widgets::text_left(ui.painter(), pos2(vx, y + row_h / 2.0), &v, ty.small(), pal.text, inner.max.x - vx);
            y += row_h;
        }

        // --- Actions
        let by = (y + sp::S2).min(inner.max.y - sp::S3);
        if by > inner.min.y + sp::S6 {
            let br = Rect::from_min_size(pos2(inner.min.x, by), vec2(w, sp::S3));
            let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(br).layout(egui::Layout::left_to_right(egui::Align::Center)));
            bui.spacing_mut().item_spacing.x = sp::S1;
            if binned.is_some() {
                if widgets::pill_button(&mut bui, &pal, ty, "Restaurar").clicked() {
                    self.actions.push(Action::Restore { all: false });
                }
                if widgets::pill_button(&mut bui, &pal, ty, "Propriedades").clicked() {
                    self.actions.push(Action::Properties(e.path.clone()));
                }
                return;
            }
            if widgets::pill_button(&mut bui, &pal, ty, "Abrir").clicked() {
                self.actions.push(Action::OpenEntry(e.path.clone(), e.is_dir));
            }
            if !e.is_dir && widgets::pill_button(&mut bui, &pal, ty, "Abrir com…").clicked() {
                self.actions.push(Action::OpenWith(e.path.clone()));
            }
            if widgets::pill_button(&mut bui, &pal, ty, "Explorador").clicked() {
                self.actions.push(Action::ShowInExplorer(e.path.clone()));
            }
        }
    }

    fn code_box(&mut self, ui: &mut Ui, rect: Rect, e: &Entry) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let bg = if pal.dark { Color32::from_black_alpha(70) } else { Color32::from_black_alpha(10) };
        ui.painter().rect_filled(rect, cr(sp::R_MD), bg);
        ui.painter().rect_stroke(rect, cr(sp::R_MD), egui::Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
        let data = match &self.preview.text {
            Some(TextState::Ready(t)) => t.clone(),
            Some(TextState::Loading) | None => {
                ui.put(Rect::from_center_size(rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                return;
            }
            Some(TextState::Binary) => {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Arquivo binário", ty.small(), pal.text_3);
                return;
            }
            Some(TextState::Failed) => {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Não foi possível ler", ty.small(), pal.text_3);
                return;
            }
        };
        let font = ty.mono();
        let key = (e.path.clone(), font.size.to_bits(), pal.dark, ui.ctx().pixels_per_point().to_bits());
        if self.preview.galley_key.as_ref() != Some(&key) {
            let lang = lang_of(&e.ext).unwrap_or(if e.ext == "md" || e.ext == "markdown" { "markdown" } else { "text" });
            let lang = if matches!(e.ext.as_str(), "md" | "markdown") { "markdown" } else { lang };
            let colors = highlight::Colors::new(pal.dark);
            let job = highlight::highlight(&data.text, lang, font.clone(), &colors);
            let code = ui.painter().layout_job(job);
            let nums: String = (1..=data.lines).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
            let gutter = ui.painter().layout_no_wrap(nums, font.clone(), pal.text_3);
            self.preview.galley = Some((code, gutter));
            self.preview.galley_key = Some(key);
        }
        let Some((code, gutter)) = self.preview.galley.clone() else { return };
        let inner = rect.shrink2(vec2(sp::S1, sp::S1));
        let mut cui = crate::app::child(ui, inner);
        cui.set_clip_rect(inner.intersect(ui.clip_rect()));
        egui::ScrollArea::both().id_salt(("code", &e.path)).auto_shrink([false, false]).show(&mut cui, |ui| {
            let gw = gutter.size().x + sp::S2;
            let size = vec2(gw + code.size().x + sp::S1, code.size().y.max(gutter.size().y) + sp::S1);
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().galley(pos2(r.min.x + gw - sp::S1 - gutter.size().x, r.min.y), gutter.clone(), pal.text_3);
            ui.painter().galley(pos2(r.min.x + gw, r.min.y), code.clone(), pal.text);
        });
        if data.truncated {
            let tag = Rect::from_min_size(pos2(rect.max.x - 112.0, rect.max.y - sp::S3 - sp::HALF), vec2(104.0, 20.0));
            ui.painter().rect_filled(tag, cr(sp::R_SM), pal.elevated);
            ui.painter().text(tag.center(), Align2::CENTER_CENTER, "Prévia parcial", ty.caption(), pal.text_2);
        }
    }
}

fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

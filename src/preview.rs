//! Preview pane: pictures, playable video/audio, GIFs, PDF pages, archive
//! contents, highlighted code/text, and details.

use crate::app::{Action, App};
use crate::fsmodel::{Entry, Kind, lang_of};
use crate::highlight;
use crate::icons::{self, Icon};
use crate::theme::sp;
use crate::thumbs::{ThumbKind, bucket};
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Galley, Rect, Sense, Ui, pos2, vec2};
use crate::archive::ArcEntry;
use crate::media::{Gif, Player};
use crate::pdf::Pdf;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

const MAX_BYTES: usize = 192 * 1024;
const MAX_LINES: usize = 1500;

pub struct TextData {
    table: Option<crate::csv_preview::Table>,
    pub text: String,
    pub lines: usize,
    pub truncated: bool,
    source: Option<crate::editor::Source>,
}

pub enum TextState {
    Loading,
    Ready(Arc<TextData>),
    Binary,
    Failed,
}

pub struct Preview {
    pub ctx: egui::Context,
    pub editor: Option<crate::editor::Editor>,
    text_path: Option<PathBuf>,
    text: Option<TextState>,
    rx: Option<Receiver<(PathBuf, TextState)>>,
    galley_key: Option<(PathBuf, u32, bool, u32)>,
    galley: Option<(Arc<Galley>, Arc<Galley>)>,
    dims: Option<(PathBuf, Option<(usize, usize)>)>,
    /// Drawn this frame (media stops when the pane goes away).
    touched: bool,
    player: Option<Player>,
    gif: Option<Gif>,
    pdf: Option<Pdf>,
    arc: Option<ArcView>,
    /// Mute carries over from one file to the next.
    muted: bool,
    /// Playback volume, 0.0 ..= 1.0 (kept between files).
    volume: f32,
}

/// Browsing state of the archive shown in the pane.
pub struct ArcView {
    path: PathBuf,
    rx: Option<Receiver<Result<Vec<ArcEntry>, String>>>,
    /// None while loading.
    state: Option<Result<Arc<Vec<ArcEntry>>, String>>,
    /// Folder inside the archive ("" = root, else "a/b").
    prefix: String,
    sel: BTreeSet<String>,
    nodes: Option<(String, Arc<Vec<Node>>)>,
    /// (files, folders, unpacked size)
    totals: (usize, usize, u64),
}

pub struct Node {
    name: String,
    path: String,
    dir: bool,
    size: u64,
    /// Files inside (folders).
    count: usize,
}

impl ArcView {
    fn open(path: &Path, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let (p, c) = (path.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(crate::archive::list(&p));
            c.request_repaint();
        });
        Self { path: path.to_path_buf(), rx: Some(rx), state: None, prefix: String::new(), sel: BTreeSet::new(), nodes: None, totals: (0, 0, 0) }
    }

    fn pump(&mut self) {
        if let Some(Ok(r)) = self.rx.as_ref().map(|rx| rx.try_recv()) {
            self.rx = None;
            self.state = Some(r.map(|v| {
                let files = v.iter().filter(|e| !e.dir).count();
                self.totals = (files, v.len() - files, v.iter().map(|e| e.size).sum());
                // A single top folder opens straight away.
                let tops: BTreeSet<&str> = v.iter().map(|e| e.path.split('/').next().unwrap_or("")).collect();
                if tops.len() == 1 && v.iter().any(|e| e.dir && !e.path.contains('/')) && v.len() > 1 {
                    self.prefix = tops.into_iter().next().unwrap_or("").to_string();
                }
                Arc::new(v)
            }));
        }
    }

    fn nodes(&mut self) -> Arc<Vec<Node>> {
        if let Some((p, n)) = &self.nodes {
            if *p == self.prefix {
                return n.clone();
            }
        }
        let Some(Ok(all)) = &self.state else { return Arc::new(Vec::new()) };
        let pre = if self.prefix.is_empty() { String::new() } else { format!("{}/", self.prefix) };
        let mut map: std::collections::BTreeMap<String, Node> = std::collections::BTreeMap::new();
        for e in all.iter() {
            let Some(rest) = e.path.strip_prefix(pre.as_str()) else { continue };
            if rest.is_empty() {
                continue;
            }
            match rest.split_once('/') {
                None => {
                    let n = map.entry(rest.to_string()).or_insert_with(|| Node {
                        name: rest.to_string(),
                        path: e.path.clone(),
                        dir: e.dir,
                        size: 0,
                        count: 0,
                    });
                    n.dir |= e.dir;
                    if !e.dir {
                        n.size = e.size;
                    }
                }
                Some((first, _)) => {
                    let n = map.entry(first.to_string()).or_insert_with(|| Node {
                        name: first.to_string(),
                        path: format!("{pre}{first}"),
                        dir: true,
                        size: 0,
                        count: 0,
                    });
                    n.dir = true;
                    if !e.dir {
                        n.size += e.size;
                        n.count += 1;
                    }
                }
            }
        }
        let mut v: Vec<Node> = map.into_values().collect();
        v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let v = Arc::new(v);
        self.nodes = Some((self.prefix.clone(), v.clone()));
        v
    }

    fn enter(&mut self, prefix: String) {
        self.prefix = prefix;
        self.sel.clear();
    }
}

impl Preview {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            ctx,
            editor: None,
            text_path: None,
            text: None,
            rx: None,
            galley_key: None,
            galley: None,
            dims: None,
            touched: false,
            player: None,
            gif: None,
            pdf: None,
            arc: None,
            muted: false,
            volume: 1.0,
        }
    }

    /// Drop the loaded text and layouts (reloaded when shown again).
    pub fn trim(&mut self) {
        self.text_path = None;
        self.text = None;
        self.rx = None;
        self.invalidate_layout();
        self.retain(None);
    }

    /// Stop/drop whatever belongs to another file than `path`.
    fn retain(&mut self, path: Option<&Path>) {
        let other = |p: &Path| Some(p) != path;
        if self.player.as_ref().is_some_and(|x| other(&x.path)) {
            self.player = None;
        }
        if self.gif.as_ref().is_some_and(|x| other(&x.path)) {
            self.gif = None;
        }
        if self.pdf.as_ref().is_some_and(|x| other(&x.path)) {
            self.pdf = None;
        }
        if self.arc.as_ref().is_some_and(|x| other(&x.path)) {
            self.arc = None;
        }
    }

    pub fn invalidate_layout(&mut self) {
        self.galley_key = None;
        self.galley = None;
    }

    pub fn pump(&mut self) {
        if !self.touched {
            self.retain(None);
        }
        self.touched = false;
        if let Some(a) = &mut self.arc {
            a.pump();
        }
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
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csv")) {
        let table = crate::csv_preview::Table::parse(&text);
        return TextState::Ready(Arc::new(TextData {
            lines: table.rows.len(), truncated: truncated_bytes || table.partial,
            text: String::new(), source: None, table: Some(table),
        }));
    }
    let text = text.replace("\r\n", "\n").replace('\t', "    ");
    let total_lines = text.lines().count();
    let (text, truncated_lines) = if total_lines > MAX_LINES {
        let end = text.match_indices('\n').nth(MAX_LINES - 1).map(|(i, _)| i).unwrap_or(text.len());
        (text[..end].to_string(), true)
    } else {
        (text, false)
    };
    let lines = text.lines().count().max(1);
    let source = if truncated_bytes { None } else { crate::editor::Source::decode(buf) };
    TextState::Ready(Arc::new(TextData { table: None, text, lines, truncated: truncated_bytes || truncated_lines, source }))
}

fn is_textual(e: &Entry) -> bool {
    matches!(e.kind, Kind::Code | Kind::Text) || (e.kind == Kind::Other && e.size < 512 * 1024 && e.ext.is_empty())
}

impl App {
    pub fn editing_preview(&self) -> bool {
        !self.drawing_inactive && self.preview.editor.is_some()
    }

    pub fn preview_pane(&mut self, ui: &mut Ui, rect: Rect, target: Option<Entry>) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        // Only the focused pane plays media (one preview state is shared).
        let live = !self.drawing_inactive;
        if live {
            self.preview.touched = true;
            self.preview.retain(target.as_ref().map(|e| e.path.as_path()));
        }
        if self.editing_preview() {
            self.show_editor(ui, rect.shrink(sp::S2));
            return;
        }
        let Some(e) = target else {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Nada selecionado", ty.body(), pal.text_3);
            return;
        };
        let inner = rect.shrink(sp::S2);
        let ppp = ui.ctx().pixels_per_point();
        let w = inner.width();
        let mut y = inner.min.y;

        let code = !e.is_dir && (e.ext == "csv" || (self.settings.preview_code && is_textual(&e)));
        let archive = live && !e.is_dir && e.kind == Kind::Archive && crate::archive::is_archive(&e.path);
        let pdf = live && !e.is_dir && e.kind == Kind::Pdf;
        let playable = live && !e.is_dir && crate::media::is_playable(&e.ext) && matches!(e.kind, Kind::Video | Kind::Audio);
        let video = playable && e.kind == Kind::Video;
        let audio = playable && e.kind == Kind::Audio;
        let gif = live && !e.is_dir && self.settings.preview_images && crate::media::is_gif(&e.ext);
        let thumb = !e.is_dir
            && ((matches!(e.kind, Kind::Image | Kind::Model) && self.settings.preview_images)
                || (e.kind == Kind::Video && self.settings.preview_videos)
                || video
                || e.kind == Kind::Pdf
                || e.kind == Kind::Font);
        // Wide content (picture, page, listing) aligns everything to the left
        // edge; an icon gets a centered column.
        let mut wide = code || archive || pdf;

        // --- Visual
        if code {
            self.preview.request_text(&e.path);
            let h = (inner.height() * 0.58).clamp(160.0, 640.0);
            let box_rect = Rect::from_min_size(pos2(inner.min.x, y), vec2(w, h));
            let mut content = box_rect;
            if live && e.ext != "csv" && !self.recycle_items.contains_key(&e.path)
                && let Some(TextState::Ready(data)) = &self.preview.text
            {
                let bar = Rect::from_min_size(box_rect.min, vec2(w, sp::S4));
                let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)));
                if let Some(source) = &data.source {
                    if widgets::pill_button(&mut tools, &pal, ty, "Editar").clicked() {
                        self.preview.editor = Some(crate::editor::Editor::new(e.path.clone(), code_language(&e.ext), source.clone()));
                    }
                } else {
                    let reason = if data.truncated { "Somente leitura · limite de 192 KiB" } else { "Somente leitura · formato incompatível" };
                    tools.label(egui::RichText::new(reason).font(ty.caption()).color(pal.text_3));
                }
                content.min.y += sp::S5;
            }
            self.code_box(ui, content, &e);
            y = box_rect.max.y + sp::S2;
        } else if archive {
            if self.preview.arc.is_none() {
                self.preview.arc = Some(ArcView::open(&e.path, ui.ctx()));
            }
            let h = (inner.height() * 0.6).clamp(200.0, 720.0);
            let box_rect = Rect::from_min_size(pos2(inner.min.x, y), vec2(w, h));
            self.archive_box(ui, box_rect, &e);
            y = box_rect.max.y + sp::S2;
        } else if pdf {
            let h = (inner.height() * 0.62).max(160.0).min(w * 1.42);
            let box_rect = Rect::from_min_size(pos2(inner.min.x, y + sp::S1), vec2(w, h));
            y = self.pdf_box(ui, box_rect, &e) + sp::S2;
        } else {
            // Pictures fill the pane's width (and grow with it); icons stay a
            // square in the middle.
            let box_h = (inner.height() * 0.55).max(120.0);
            let side = w.min(box_h).min(360.0);
            let box_rect = if thumb || gif {
                Rect::from_min_size(pos2(inner.min.x, y + sp::S1), vec2(w, box_h.min(w * 1.25)))
            } else {
                let side = if audio { side.min(160.0) } else { side };
                Rect::from_min_size(pos2(inner.center().x - side / 2.0, y + sp::S1), vec2(side, side))
            };
            let mut drawn = false;
            let mut bottom = box_rect.max.y;
            let px = bucket(box_rect.width().max(box_rect.height()) * ppp);
            // A playing video or animated GIF replaces the still thumbnail.
            // Live frames are decoded at the size they're shown, not a bucket.
            let snap = |v: f32| ((v * ppp).ceil() as u32).div_ceil(64) * 64;
            let live_frame = if video {
                self.preview.player.as_mut().and_then(|p| {
                    let st = p.status();
                    let side = if st.size[0] > 0 && st.size[1] > 0 {
                        let f = crate::views::fit_rect(box_rect, vec2(st.size[0] as f32, st.size[1] as f32));
                        f.width().max(f.height())
                    } else {
                        box_rect.width()
                    };
                    p.set_max_px(snap(side).min(1920));
                    p.texture(ui.ctx())
                })
            } else if gif {
                if self.preview.gif.is_none() {
                    let side = box_rect.width().max(box_rect.height());
                    self.preview.gif = Some(Gif::new(&e.path, ui.ctx(), snap(side).min(768)));
                }
                self.preview.gif.as_mut().and_then(|g| g.texture(ui.ctx()))
            } else {
                None
            };
            let still = if live_frame.is_none() && (thumb || gif) {
                self.thumbs.get_or_nearest(&e.path, px, ThumbKind::Thumbnail)
            } else {
                None
            };
            let live_frame = live_frame.map(|(t, s)| (t, vec2(s[0] as f32, s[1] as f32)));
            if let Some((tex, size)) = live_frame.or(still) {
                // Top-aligned so the details sit right under the picture.
                let fit = crate::views::fit_rect(box_rect, size);
                let fit = fit.translate(vec2(0.0, box_rect.min.y - fit.min.y));
                bottom = fit.max.y;
                ui.painter().image(tex, fit, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                drawn = true;
                wide = true;
                if video {
                    self.video_overlay(ui, fit, &e.path);
                } else if gif {
                    self.gif_overlay(ui, fit);
                } else if e.kind == Kind::Video {
                    play_badge(ui, fit.center(), false);
                }
            } else if (thumb || gif) && !self.thumbs.is_failed(&e.path, px, ThumbKind::Thumbnail) {
                ui.put(Rect::from_center_size(box_rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                drawn = true;
                wide = true;
            } else if thumb && crate::artwork::supported(&e.ext) {
                let msg = match e.ext.as_str() {
                    "ai" => "Salve o AI com compatibilidade PDF.",
                    "psd" => "Prévia composta indisponível.",
                    _ => "Prévia indisponível.",
                };
                ui.painter().text(box_rect.center(), Align2::CENTER_CENTER, msg, ty.small(), pal.text_3);
                drawn = true;
            } else if e.kind.wants_shell_icon() {
                if let Some((tex, _)) = self.thumbs.get(&e.path, bucket(96.0 * ppp), ThumbKind::Icon) {
                    ui.painter().image(tex, Rect::from_center_size(box_rect.center(), vec2(96.0, 96.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    drawn = true;
                }
            }
            if !drawn {
                let (ic, color) = e.icon(&pal);
                let s = if e.is_dir { box_rect.width() * 0.6 } else { box_rect.width() * 0.42 };
                icons::paint_centered(ui.painter(), ic, box_rect, s.min(128.0), color);
            }
            y = bottom + sp::S1;
            if playable {
                // Under a video the bar spans the picture; under the audio
                // icon it gets a comfortable width in the middle.
                let bw = if wide { w } else { w.min(420.0) };
                let bar = Rect::from_min_size(pos2(inner.center().x - bw / 2.0, y), vec2(bw, sp::S4));
                self.media_bar(ui, bar, &e.path, video);
                y = bar.max.y;
            }
            y += sp::S1;
        }

        // Text column: the full width next to wide content, else a centered
        // column that keeps the details together under the icon.
        let col_w = if wide { w } else { w.min(380.0) };
        let col = Rect::from_min_size(pos2(if wide { inner.min.x } else { inner.center().x - col_w / 2.0 }, y), vec2(col_w, (inner.max.y - y).max(0.0)));

        // --- Title
        let mut job = egui::text::LayoutJob::single_section(e.name.clone(), egui::TextFormat { font_id: ty.title(), color: pal.text, ..Default::default() });
        job.wrap = egui::text::TextWrapping { max_width: col_w, max_rows: 3, break_anywhere: true, overflow_character: Some('…') };
        job.halign = if wide { egui::Align::Min } else { egui::Align::Center };
        let g = ui.painter().layout_job(job);
        let gx = if wide { col.min.x } else { col.center().x };
        let gh = g.size().y;
        ui.painter().galley(pos2(gx, y), g, pal.text);
        y += gh + sp::HALF;
        let sub = if e.is_dir {
            let n = self.dirs.get(&e.path).filter(|d| !d.loading || !d.entries.is_empty()).map(|d| d.entries.iter().filter(|x| x.visible(self.settings.show_hidden, self.settings.hide_protected)).count());
            match n {
                Some(n) => format!("Pasta · {}", util::format_count(n, "item", "itens")),
                None => "Pasta".into(),
            }
        } else {
            format!("{} · {}", e.kind_label(), util::format_size(e.size))
        };
        let anchor = if wide { Align2::LEFT_TOP } else { Align2::CENTER_TOP };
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
        if let Some(g) = self.preview.gif.as_ref().filter(|g| g.frame_count() > 1) {
            rows.push(("Quadros", g.frame_count().to_string()));
        }
        if let Some(st) = self.preview.player.as_ref().map(|p| p.status()).filter(|s| s.ready) {
            if st.duration > 0.0 {
                rows.push(("Duração", crate::media::clock(st.duration)));
            }
            if st.has_video && st.size[0] > 0 {
                rows.push(("Resolução", format!("{} × {}", st.size[0], st.size[1])));
            }
        }
        if let Some(n) = self.preview.pdf.as_ref().and_then(|p| p.pages) {
            rows.push(("Páginas", n.to_string()));
        }
        if let Some(a) = self.preview.arc.as_ref().filter(|a| matches!(a.state, Some(Ok(_)))) {
            let (files, dirs, total) = a.totals;
            let mut c = util::format_count(files, "arquivo", "arquivos");
            if dirs > 0 {
                c += &format!(", {}", util::format_count(dirs, "pasta", "pastas"));
            }
            rows.push(("Conteúdo", c));
            rows.push(("Descompactado", util::format_size(total)));
        }
        if code {
            if let Some(TextState::Ready(t)) = &self.preview.text {
                let lang = lang_of(&e.ext).unwrap_or("texto");
                rows.push(("Linhas", format!("{}{}", t.lines, if t.truncated { "+" } else { "" })));
                if let Some(table) = &t.table {
                    rows.push(("Colunas", table.columns.to_string()));
                } else {
                    rows.push(("Linguagem", lang.to_string()));
                }
            }
        }
        if binned.is_none() {
            rows.push(("Local", e.path.parent().map(|p| p.display().to_string()).unwrap_or_default()));
        }

        let row_h = sp::S3;
        let key_w = 104.0;
        // Centered column: the block (labels + values) is centered as a whole.
        let block_x = if wide {
            col.min.x
        } else {
            let vw = rows.iter().map(|(_, v)| ui.painter().layout_no_wrap(v.clone(), ty.small(), pal.text).size().x).fold(0.0, f32::max);
            let bw = (key_w + vw).min(col_w);
            col.center().x - bw / 2.0
        };
        for (k, v) in rows {
            if y + row_h > inner.max.y - sp::S5 {
                break;
            }
            ui.painter().text(pos2(block_x, y + row_h / 2.0), Align2::LEFT_CENTER, k, ty.small(), pal.text_3);
            let vx = block_x + key_w;
            widgets::text_left(ui.painter(), pos2(vx, y + row_h / 2.0), &v, ty.small(), pal.text, col.max.x - vx);
            y += row_h;
        }

        // --- Actions
        let by = (y + sp::S2).min(inner.max.y - sp::S3);
        if by > inner.min.y + sp::S6 {
            let labels: Vec<&str> = if binned.is_some() {
                vec!["Restaurar", "Propriedades"]
            } else if e.is_dir {
                vec!["Abrir", "Explorador"]
            } else {
                vec!["Abrir", "Abrir com…", "Explorador"]
            };
            let total: f32 = labels.iter().map(|l| pill_w(ui, ty, &pal, l)).sum::<f32>() + sp::S1 * (labels.len() as f32 - 1.0);
            let bx = if wide { col.min.x } else { (col.center().x - total / 2.0).max(col.min.x) };
            let br = Rect::from_min_size(pos2(bx, by), vec2(col.max.x - bx, sp::S3));
            let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(br).layout(egui::Layout::left_to_right(egui::Align::Center)));
            bui.spacing_mut().item_spacing.x = sp::S1;
            for l in labels {
                if !widgets::pill_button(&mut bui, &pal, ty, l).clicked() {
                    continue;
                }
                self.actions.push(match l {
                    "Restaurar" => Action::Restore { all: false },
                    "Propriedades" => Action::Properties(e.path.clone()),
                    "Abrir" => Action::OpenEntry(e.path.clone(), e.is_dir),
                    "Abrir com…" => Action::OpenWith(e.path.clone()),
                    _ => Action::ShowInExplorer(e.path.clone()),
                });
            }
        }
    }

    /// Big play button and click-to-toggle over the video picture.
    fn video_overlay(&mut self, ui: &mut Ui, fit: Rect, path: &Path) {
        let r = ui.interact(fit, egui::Id::unique("preview-video-area"), Sense::click());
        let playing = self.preview.player.as_ref().is_some_and(|p| {
            let s = p.status();
            !s.paused && !s.ended && s.error.is_none()
        });
        if r.double_clicked() {
            self.actions.push(Action::OpenEntry(path.to_path_buf(), false));
        } else if r.clicked() {
            self.toggle_media(ui.ctx(), path, fit.width());
        }
        if !playing {
            play_badge(ui, fit.center(), r.hovered());
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some(err) = self.preview.player.as_ref().and_then(|p| p.status().error) {
            let tag = Rect::from_center_size(pos2(fit.center().x, fit.max.y - sp::S3), vec2(fit.width().min(320.0), sp::S3));
            ui.painter().rect_filled(tag, cr(sp::R_MD), Color32::from_black_alpha(180));
            widgets::text_left(ui.painter(), pos2(tag.min.x + sp::S1, tag.center().y), &err, self.ty.caption(), Color32::WHITE, tag.width() - sp::S2);
        }
    }

    fn gif_overlay(&mut self, ui: &mut Ui, fit: Rect) {
        let Some(g) = self.preview.gif.as_mut() else { return };
        if !g.animated() {
            return;
        }
        let r = ui.interact(fit, egui::Id::unique("preview-gif-area"), Sense::click());
        if r.clicked() {
            g.paused = !g.paused;
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        {
            let b = Rect::from_min_size(pos2(fit.min.x + sp::S1, fit.max.y - sp::S1 - 28.0), vec2(28.0, 28.0));
            ui.painter().rect_filled(b, cr(sp::R_MD), Color32::from_black_alpha(if r.hovered() { 190 } else { 120 }));
            let ic = if g.paused { Icon::Play } else { Icon::Pause };
            icons::paint_centered(ui.painter(), ic, b, 14.0, Color32::WHITE);
        }
    }

    fn toggle_media(&mut self, ctx: &egui::Context, path: &Path, width: f32) {
        match &mut self.preview.player {
            Some(p) if p.status().error.is_none() => p.toggle(),
            _ => {
                let px = bucket(width * ctx.pixels_per_point()).min(1920);
                self.preview.player = Some(Player::new(path, ctx, self.preview.muted, self.preview.volume, px));
            }
        }
    }

    /// Play/pause, position, seek bar, volume and mute.
    fn media_bar(&mut self, ui: &mut Ui, rect: Rect, path: &Path, video: bool) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let st = self.preview.player.as_ref().map(|p| p.status()).unwrap_or_default();
        let started = self.preview.player.is_some();
        let playing = started && !st.paused && !st.ended && st.error.is_none();
        let muted = if started { st.muted } else { self.preview.muted };
        let volume = self.preview.volume;
        let silent = muted || volume <= 0.0;
        let pos = if started { crate::media::clock(st.position) } else { "0:00".into() };
        let dur = if st.duration > 0.0 { crate::media::clock(st.duration) } else { "--:--".into() };
        let time = format!("{pos} / {dur}");
        let tw = ui.painter().layout_no_wrap(time.clone(), ty.caption(), pal.text_2).size().x;

        let b = sp::BUTTON;
        let cy = rect.center().y;
        let vol_w = (rect.width() * 0.2).clamp(44.0, 80.0);
        let play_r = Rect::from_center_size(pos2(rect.min.x + b / 2.0, cy), vec2(b, b));
        let mute_r = Rect::from_center_size(pos2(rect.max.x - vol_w - b / 2.0, cy), vec2(b, b));
        let vol_r = Rect::from_min_max(pos2(mute_r.max.x, rect.min.y), pos2(rect.max.x, rect.max.y));
        let time_r = Rect::from_min_max(pos2(mute_r.min.x - sp::HALF - tw, rect.min.y), pos2(mute_r.min.x - sp::HALF, rect.max.y));
        let track = Rect::from_min_max(pos2(play_r.max.x + sp::S1, rect.min.y), pos2(time_r.min.x - sp::S1, rect.max.y));

        let mut bui = crate::app::child(ui, rect);
        let tip = if playing { "Pausar" } else { "Reproduzir" };
        let play_clicked = bui
            .scope_builder(egui::UiBuilder::new().max_rect(play_r), |ui| widgets::icon_button(ui, &pal, if playing { Icon::Pause } else { Icon::Play }, tip, false).clicked())
            .inner;
        let mtip = if silent { "Ativar som" } else { "Silenciar" };
        let mute_icon = if silent {
            Icon::VolumeMute
        } else if volume < 0.5 {
            Icon::VolumeLow
        } else {
            Icon::VolumeHigh
        };
        let mute_resp = bui.scope_builder(egui::UiBuilder::new().max_rect(mute_r), |ui| widgets::icon_button(ui, &pal, mute_icon, mtip, silent)).inner;
        ui.painter().text(pos2(time_r.max.x, cy), Align2::RIGHT_CENTER, &time, ty.caption(), pal.text_2);

        let mut seek = None;
        if track.width() > 16.0 {
            let resp = ui.interact(track, egui::Id::unique(("preview-media-seek", path)), Sense::click_and_drag());
            let frac = if st.duration > 0.0 { (st.position / st.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
            let line = Rect::from_center_size(track.center(), vec2(track.width() - 8.0, 4.0));
            ui.painter().rect_filled(line, cr(2), pal.separator);
            let mut done = line;
            done.max.x = line.min.x + line.width() * frac;
            ui.painter().rect_filled(done, cr(2), pal.accent);
            let hot = resp.hovered() || resp.dragged();
            if hot && st.duration > 0.0 {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter().circle_filled(pos2(done.max.x, line.center().y), if hot { 6.0 } else { 4.5 }, if hot { pal.text } else { pal.accent });
            if (resp.clicked() || resp.dragged()) && st.duration > 0.0 {
                if let Some(p) = resp.interact_pointer_pos() {
                    let f = ((p.x - line.min.x) / line.width()).clamp(0.0, 1.0) as f64;
                    seek = Some(f * st.duration);
                }
            }
        }

        // Volume: drag/click the slider, or scroll over it or the speaker.
        let mut new_volume = None;
        {
            let resp = ui.interact(vol_r, egui::Id::unique(("preview-media-volume", path)), Sense::click_and_drag());
            let line = Rect::from_center_size(vol_r.center(), vec2(vol_r.width() - 12.0, 4.0));
            let shown = if silent { 0.0 } else { volume };
            ui.painter().rect_filled(line, cr(2), pal.separator);
            let mut done = line;
            done.max.x = line.min.x + line.width() * shown;
            ui.painter().rect_filled(done, cr(2), if silent { pal.text_3 } else { pal.accent });
            let hot = resp.hovered() || resp.dragged();
            if hot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter().circle_filled(pos2(done.max.x, line.center().y), if hot { 6.0 } else { 4.5 }, if hot { pal.text } else if silent { pal.text_3 } else { pal.accent });
            if resp.clicked() || resp.dragged() {
                if let Some(p) = resp.interact_pointer_pos() {
                    new_volume = Some(((p.x - line.min.x) / line.width()).clamp(0.0, 1.0));
                }
            }
            if resp.hovered() || mute_resp.hovered() {
                let wheel: f32 = ui.input(|i| {
                    i.events
                        .iter()
                        .map(|e| match e {
                            egui::Event::MouseWheel { delta, unit, .. } => match unit {
                                egui::MouseWheelUnit::Point => delta.y / 50.0,
                                _ => delta.y,
                            },
                            _ => 0.0,
                        })
                        .sum()
                });
                if wheel != 0.0 {
                    let base = if silent { 0.0 } else { volume };
                    new_volume = Some((base + wheel * 0.05).clamp(0.0, 1.0));
                }
            }
            let pct = format!("Volume: {}%", (shown * 100.0).round() as i32);
            resp.on_hover_text(pct);
        }

        if play_clicked {
            self.toggle_media(ui.ctx(), path, rect.width());
        }
        if mute_resp.clicked() {
            // Unmuting from zero volume brings the sound back at a usable level.
            let unmute = silent;
            if unmute && self.preview.volume <= 0.0 {
                self.preview.volume = 0.5;
                if let Some(p) = &mut self.preview.player {
                    p.set_volume(0.5);
                }
            }
            self.preview.muted = !unmute;
            if let Some(p) = &mut self.preview.player {
                p.set_muted(!unmute);
            }
        }
        if let Some(v) = new_volume {
            self.preview.volume = v;
            if let Some(p) = &mut self.preview.player {
                p.set_volume(v);
            }
            // Raising the volume unmutes.
            if v > 0.0 && muted {
                self.preview.muted = false;
                if let Some(p) = &mut self.preview.player {
                    p.set_muted(false);
                }
            }
        }
        if let (Some(t), Some(p)) = (seek, &mut self.preview.player) {
            p.seek(t);
        }
        if !video {
            if let Some(err) = st.error {
                ui.painter().text(pos2(rect.center().x, rect.max.y + sp::HALF), Align2::CENTER_TOP, err, ty.caption(), pal.text_3);
            }
        }
    }

    /// The current PDF page with page navigation; returns the bottom edge.
    fn pdf_box(&mut self, ui: &mut Ui, rect: Rect, e: &Entry) -> f32 {
        let (pal, ty) = (self.pal.clone(), self.ty);
        if self.preview.pdf.is_none() {
            self.preview.pdf = Some(Pdf::open(&e.path, ui.ctx()));
        }
        let ppp = ui.ctx().pixels_per_point();
        let Some(pdf) = self.preview.pdf.as_mut() else { return rect.max.y };
        let tex = pdf.texture(ui.ctx(), (rect.width() * ppp) as u32).map(|(t, s)| (t, vec2(s[0] as f32, s[1] as f32)));
        let mut bottom = rect.max.y;
        let mut open = false;
        match tex {
            Some((tex, size)) => {
                let fit = crate::views::fit_rect(rect, size);
                let fit = fit.translate(vec2(0.0, rect.min.y - fit.min.y));
                bottom = fit.max.y;
                ui.painter().rect_filled(fit.expand(1.0), cr(2), pal.separator);
                ui.painter().image(tex, fit, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                let r = ui.interact(fit, egui::Id::unique("preview-pdf-page"), Sense::click());
                open = r.double_clicked();
                // The wheel over the page turns pages.
                if r.hovered() {
                    let dy: f32 = ui.input(|i| {
                        i.events.iter().map(|ev| if let egui::Event::MouseWheel { delta, .. } = ev { delta.y } else { 0.0 }).sum()
                    });
                    if dy.abs() > 0.0 {
                        pdf.go(if dy < 0.0 { 1 } else { -1 });
                    }
                }
            }
            None => {
                if let Some(err) = &pdf.error {
                    let (ic, color) = e.icon(&pal);
                    let c = rect.center() - vec2(0.0, sp::S3);
                    icons::paint_centered(ui.painter(), ic, Rect::from_center_size(c, vec2(64.0, 64.0)), 64.0, color);
                    ui.painter().text(c + vec2(0.0, 48.0), Align2::CENTER_CENTER, err, ty.small(), pal.text_3);
                } else {
                    ui.put(Rect::from_center_size(rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                }
            }
        }
        let pages = pdf.pages;
        let page = pdf.page;
        if open {
            self.actions.push(Action::OpenEntry(e.path.clone(), false));
        }
        let Some(n) = pages.filter(|&n| n > 1) else { return bottom };
        let bar = Rect::from_min_size(pos2(rect.min.x, bottom + sp::S1), vec2(rect.width(), sp::BUTTON));
        let label = format!("Página {} de {}", page + 1, n);
        let lw = ui.painter().layout_no_wrap(label.clone(), ty.small(), pal.text).size().x;
        let b = sp::BUTTON;
        let total = lw + 2.0 * b + sp::S2;
        let x0 = bar.center().x - total / 2.0;
        let prev_r = Rect::from_min_size(pos2(x0, bar.min.y), vec2(b, b));
        let next_r = Rect::from_min_size(pos2(x0 + total - b, bar.min.y), vec2(b, b));
        ui.painter().text(bar.center(), Align2::CENTER_CENTER, label, ty.small(), pal.text);
        let mut bui = crate::app::child(ui, bar);
        let prev = bui
            .scope_builder(egui::UiBuilder::new().max_rect(prev_r), |ui| widgets::icon_button_sized(ui, &pal, Icon::AngleLeft, "Página anterior", false, page > 0).clicked())
            .inner;
        let next = bui
            .scope_builder(egui::UiBuilder::new().max_rect(next_r), |ui| widgets::icon_button_sized(ui, &pal, Icon::AngleRight, "Próxima página", false, page + 1 < n).clicked())
            .inner;
        if let Some(p) = &mut self.preview.pdf {
            if prev {
                p.go(-1);
            }
            if next {
                p.go(1);
            }
        }
        bar.max.y
    }

    /// Contents of an archive: browse folders, pick items, extract or open them.
    fn archive_box(&mut self, ui: &mut Ui, rect: Rect, e: &Entry) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        let bg = if pal.dark { Color32::from_black_alpha(70) } else { Color32::from_black_alpha(10) };
        ui.painter().rect_filled(rect, cr(sp::R_MD), bg);
        ui.painter().rect_stroke(rect, cr(sp::R_MD), egui::Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
        let Some(av) = self.preview.arc.as_mut() else { return };
        match &av.state {
            None => {
                ui.put(Rect::from_center_size(rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().color(pal.text_3));
                return;
            }
            Some(Err(err)) => {
                let err = err.clone();
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, err, ty.small(), pal.text_3);
                return;
            }
            Some(Ok(_)) => {}
        }
        let nodes = av.nodes();
        let head = Rect::from_min_size(rect.min, vec2(rect.width(), sp::S5));
        let foot = Rect::from_min_max(pos2(rect.min.x, rect.max.y - sp::S5), rect.max);
        let list = Rect::from_min_max(pos2(rect.min.x, head.max.y), pos2(rect.max.x, foot.min.y));
        widgets::hairline(ui.painter(), pos2(rect.min.x, head.max.y), pos2(rect.max.x, head.max.y), pal.separator);
        widgets::hairline(ui.painter(), pos2(rect.min.x, foot.min.y), pos2(rect.max.x, foot.min.y), pal.separator);

        // Header: back + where we are inside the archive.
        let b = sp::BUTTON;
        let back_r = Rect::from_min_size(pos2(head.min.x + sp::HALF, head.center().y - b / 2.0), vec2(b, b));
        let mut hui = crate::app::child(ui, head);
        let go_up = hui
            .scope_builder(egui::UiBuilder::new().max_rect(back_r), |ui| widgets::icon_button_sized(ui, &pal, Icon::AngleLeft, "Voltar", false, !av.prefix.is_empty()).clicked())
            .inner;
        let where_ = if av.prefix.is_empty() { e.name.clone() } else { format!("{} › {}", e.name, av.prefix.replace('/', " › ")) };
        let tx = back_r.max.x + sp::HALF;
        widgets::text_left(ui.painter(), pos2(tx, head.center().y), &where_, ty.small(), pal.text_2, head.max.x - tx - sp::S1);
        if go_up {
            let up = av.prefix.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default();
            av.enter(up);
            return;
        }

        // Rows: click selects (Ctrl/Shift or the box add), double-click opens.
        let mut enter = None;
        let mut open = None;
        let row_h = 28.0;
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let inner_list = list.shrink2(vec2(sp::HALF, sp::HALF));
        let mut lui = crate::app::child(ui, inner_list);
        lui.set_clip_rect(inner_list.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical().id_salt(("arc", &e.path, &av.prefix)).auto_shrink([false, false]).show_rows(&mut lui, row_h, nodes.len(), |ui, range| {
            for i in range {
                let n = &nodes[i];
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                let on = av.sel.contains(&n.path);
                if on {
                    ui.painter().rect_filled(r, cr(sp::R_SM), pal.accent_soft);
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, cr(sp::R_SM), pal.input_bg);
                }
                let cb = Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(14.0, 14.0));
                if on {
                    ui.painter().rect_filled(cb, cr(3), pal.accent);
                    icons::paint_centered(ui.painter(), Icon::Check, cb, 12.0, Color32::WHITE);
                } else {
                    ui.painter().rect_stroke(cb, cr(3), egui::Stroke::new(1.0, if resp.hovered() { pal.text_2 } else { pal.text_3 }), egui::StrokeKind::Inside);
                }
                let (ic, color) = node_icon(n, &pal);
                icons::paint_centered(ui.painter(), ic, Rect::from_center_size(pos2(r.min.x + 40.0, r.center().y), vec2(16.0, 16.0)), 16.0, color);
                let detail = if n.dir { util::format_count(n.count, "arquivo", "arquivos") } else { util::format_size(n.size) };
                let dr = widgets::text_right(ui.painter(), pos2(r.max.x - sp::S1, r.center().y), &detail, ty.caption(), pal.text_3);
                widgets::text_left(ui.painter(), pos2(r.min.x + 56.0, r.center().y), &n.name, ty.small(), pal.text, dr.min.x - r.min.x - 56.0 - sp::S1);
                if resp.double_clicked() {
                    if n.dir {
                        enter = Some(n.path.clone());
                    } else {
                        open = Some(n.path.clone());
                    }
                } else if resp.clicked() {
                    let on_box = resp.interact_pointer_pos().is_some_and(|p| p.x < r.min.x + 28.0);
                    if on_box || ctrl || shift {
                        if !av.sel.remove(&n.path) {
                            av.sel.insert(n.path.clone());
                        }
                    } else if on && av.sel.len() == 1 {
                        av.sel.clear();
                    } else {
                        av.sel.clear();
                        av.sel.insert(n.path.clone());
                    }
                }
            }
        });
        if nodes.is_empty() {
            ui.painter().text(list.center(), Align2::CENTER_CENTER, "Pasta vazia", ty.small(), pal.text_3);
        }

        // Footer: select all + extract.
        let nsel = av.sel.len();
        let all_on = nsel > 0 && nsel == nodes.len();
        let left = if all_on { "Limpar seleção" } else { "Selecionar tudo" };
        let right = if nsel == 0 { "Extrair tudo…".to_string() } else { format!("Extrair {} selecionado{}…", nsel, if nsel == 1 { "" } else { "s" }) };
        let (lw, rw) = (pill_w(ui, ty, &pal, left), pill_w(ui, ty, &pal, &right));
        let fy = foot.center().y - sp::S3 / 2.0;
        let left_r = Rect::from_min_size(pos2(foot.min.x + sp::S1, fy), vec2(lw, sp::S3));
        let right_r = Rect::from_min_size(pos2(foot.max.x - sp::S1 - rw, fy), vec2(rw, sp::S3));
        let mut fui = crate::app::child(ui, foot);
        let toggle_all = fui.scope_builder(egui::UiBuilder::new().max_rect(left_r), |ui| widgets::pill_button(ui, &pal, ty, left).clicked()).inner;
        let extract = fui.scope_builder(egui::UiBuilder::new().max_rect(right_r), |ui| accent_pill(ui, &pal, ty, &right).clicked()).inner;
        if toggle_all {
            if all_on {
                av.sel.clear();
            } else {
                av.sel = nodes.iter().map(|n| n.path.clone()).collect();
            }
        }
        if let Some(p) = enter {
            av.enter(p);
        }
        let items: Vec<String> = av.sel.iter().cloned().collect();
        if let Some(item) = open {
            self.actions.push(Action::OpenArchiveItem { archive: e.path.clone(), item });
        }
        if extract {
            self.actions.push(if items.is_empty() { Action::ExtractTo(e.path.clone()) } else { Action::ExtractItems { archive: e.path.clone(), items } });
        }
    }

    fn code_box(&mut self, ui: &mut Ui, rect: Rect, e: &Entry) {
        let (pal, ty) = (self.pal.clone(), self.ty);
        code_frame(ui, rect, &pal);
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
        if let Some(table) = &data.table {
            table.show(ui, rect, &e.path, &pal, ty, data.truncated);
            return;
        }
        let font = ty.mono();
        let key = (e.path.clone(), font.size.to_bits(), pal.dark, ui.ctx().pixels_per_point().to_bits());
        if self.preview.galley_key.as_ref() != Some(&key) {
            let lang = code_language(&e.ext);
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

fn code_language(ext: &str) -> &'static str {
    if matches!(ext, "md" | "markdown") { "markdown" } else { lang_of(ext).unwrap_or("text") }
}

pub(crate) fn code_frame(ui: &Ui, rect: Rect, pal: &crate::theme::Palette) {
    let bg = if pal.dark { Color32::from_black_alpha(70) } else { Color32::from_black_alpha(10) };
    ui.painter().rect_filled(rect, cr(sp::R_MD), bg);
    ui.painter().rect_stroke(rect, cr(sp::R_MD), egui::Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
}

fn pill_w(ui: &Ui, ty: crate::theme::Type, pal: &crate::theme::Palette, label: &str) -> f32 {
    let tw = ui.painter().layout_no_wrap(label.to_string(), ty.small(), pal.text).size().x;
    util::snap8(tw + sp::S2 + sp::S1)
}

/// Pill in the accent color (the main action).
fn accent_pill(ui: &mut Ui, pal: &crate::theme::Palette, ty: crate::theme::Type, label: &str) -> egui::Response {
    let w = pill_w(ui, ty, pal, label);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, sp::S3), Sense::click());
    let fill = if resp.hovered() { pal.accent.gamma_multiply(0.85) } else { pal.accent };
    ui.painter().rect_filled(rect, cr(sp::R_MD), fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, ty.small(), Color32::WHITE);
    resp
}

/// Round play badge drawn over video pictures.
fn play_badge(ui: &Ui, c: egui::Pos2, hot: bool) {
    ui.painter().circle_filled(c, 24.0, Color32::from_black_alpha(if hot { 190 } else { 140 }));
    icons::paint_centered(ui.painter(), Icon::Play, Rect::from_center_size(c, vec2(22.0, 22.0)), 22.0, Color32::WHITE);
}

fn node_icon(n: &Node, pal: &crate::theme::Palette) -> (icons::Ico, Color32) {
    let ext = if n.dir { String::new() } else { n.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default() };
    let e = Entry {
        name: n.name.clone(),
        lower: String::new(),
        path: PathBuf::new(),
        kind: if n.dir { Kind::Folder } else { crate::fsmodel::kind_of(&ext) },
        ext,
        is_dir: n.dir,
        size: n.size,
        modified: None,
        created: None,
        hidden: false,
        protected: false,
    };
    e.icon(pal)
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

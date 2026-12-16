//! Partition manager window: a map of every disk, actions for the selected
//! partition, and one dialog per action with a preview of the result.

use crate::app::App;
use crate::disk::{self, Disk, Fs, GB, Kind, MB, Op, Part, Plan, Run, Seg, align_down, align_up};
use crate::icons::{self, Icon};
use crate::theme::{Palette, Type, sp};
use crate::util::format_size;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Id, Key, Modifiers, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::sync::mpsc;

const W: f32 = 880.0;
const MAP_H: f32 = 64.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sel {
    Part(u64),
    Free(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    Body,
    Left,
    Right,
}

pub enum Dialog {
    Resize { disk: u32, offset: u64, new_off: u64, size: u64, drag: Option<(Grab, u64, u64)> },
    Create { disk: u32, at: u64, max: u64, size: u64, fs: Fs, label: String, from: Option<u64> },
    Merge { disk: u32, offset: u64, pick: usize },
    Format { disk: u32, offset: u64, fs: Fs, label: String, sure: bool },
    Delete { disk: u32, offset: u64, sure: bool },
    Convert { disk: u32, offset: u64, to: Fs },
}

#[derive(Default)]
pub struct DiskUi {
    pub disks: Vec<Disk>,
    loading: Option<mpsc::Receiver<Vec<Disk>>>,
    loaded: bool,
    pub sel: Option<(u32, Sel)>,
    pub dialog: Option<Dialog>,
    pub run: Option<Run>,
    error: Option<String>,
    /// Open the Format dialog for this drive letter once the disks load.
    format_letter: Option<char>,
    loading_since: Option<std::time::Instant>,
    /// A format is starting on this drive: the app moves its views away
    /// from it so nothing of ours keeps the volume busy.
    pub leave: Option<char>,
}

impl DiskUi {
    pub fn refresh(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(disk::list());
            ctx.request_repaint();
        });
        self.loading = Some(rx);
        self.loading_since = Some(std::time::Instant::now());
        self.error = None;
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            let got = match rx.try_recv() {
                Ok(d) => Some(d),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The reading thread died: say so instead of loading forever.
                    self.loading = None;
                    self.loaded = true;
                    self.format_letter = None;
                    self.error = Some("Não foi possível ler os discos deste computador. Tente Atualizar.".into());
                    return;
                }
            };
            if let Some(d) = got {
                self.disks = d;
                self.loading = None;
                self.loaded = true;
                // Drop a selection that no longer exists.
                if let Some((di, s)) = self.sel {
                    let ok = self.disks.iter().find(|d| d.index == di).is_some_and(|d| match s {
                        Sel::Part(o) => d.part_at(o).is_some(),
                        Sel::Free(o) => d.segments().iter().any(|x| matches!(x, Seg::Free { offset, .. } if *offset == o)),
                    });
                    if !ok {
                        self.sel = None;
                    }
                }
                if let Some(l) = self.format_letter.take() {
                    let hit = self.disks.iter().find_map(|d| d.parts.iter().find(|p| p.vol.as_ref().is_some_and(|v| v.letter == Some(l))).map(|p| (d.index, p.clone())));
                    match hit {
                        Some((di, p)) => {
                            self.sel = Some((di, Sel::Part(p.offset)));
                            let d = self.disk(di).unwrap();
                            match destructive(d, &p) {
                                Ok(()) => self.dialog = Some(format_dialog(di, &p)),
                                Err(e) => self.error = Some(e),
                            }
                        }
                        None => self.error = Some(format!("A unidade {l}: não foi encontrada em nenhum disco.")),
                    }
                }
            }
        }
    }

    /// Open the manager on drive `letter` with its Format dialog.
    pub fn open_format(&mut self, letter: char, ctx: &egui::Context) {
        if self.running() {
            return;
        }
        self.dialog = None;
        self.format_letter = Some(letter);
        self.refresh(ctx);
    }

    fn disk(&self, i: u32) -> Option<&Disk> {
        self.disks.iter().find(|d| d.index == i)
    }

    fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| !r.status.lock().unwrap().done)
    }
}

// --- Rules ---------------------------------------------------------------------

type Check = Result<(), String>;

fn base(d: &Disk, p: &Part) -> Check {
    if d.dynamic {
        return Err("Discos dinâmicos não são suportados".into());
    }
    if p.kind.protected() {
        return Err(format!("Partição de {}: protegida para o computador continuar iniciando", p.kind.name()));
    }
    if p.logical {
        return Err("Partições lógicas (MBR estendida) não são suportadas".into());
    }
    Ok(())
}

/// Format dialog prefilled with the partition's current file system and name.
fn format_dialog(di: u32, p: &Part) -> Dialog {
    let fs = match p.fs().to_uppercase().as_str() {
        "FAT32" => Fs::Fat32,
        "EXFAT" => Fs::ExFat,
        _ if p.kind == Kind::Linux => Fs::Ext4,
        _ => Fs::Ntfs,
    };
    let label = p.vol.as_ref().map(|v| v.label.clone()).unwrap_or_default();
    Dialog::Format { disk: di, offset: p.offset, fs, label, sure: false }
}

fn pagefile(p: &Part) -> bool {
    p.vol.as_ref().is_some_and(|v| v.pagefile)
}

fn movable(p: &Part) -> Check {
    if p.windows() {
        return Err("A partição do Windows não pode ser movida com o Windows em uso".into());
    }
    if pagefile(p) {
        return Err("Tem o arquivo de paginação ou hibernação do Windows".into());
    }
    Ok(())
}

fn can_resize(d: &Disk, i: usize) -> Check {
    let p = &d.parts[i];
    base(d, p)?;
    if p.is_ntfs() {
        return Ok(());
    }
    movable(p).map_err(|e| format!("{e}; e só partições NTFS mudam de tamanho"))?;
    let (b, a) = d.room(i);
    if b + a == 0 {
        return Err("Não há espaço livre ao lado para mover, e só partições NTFS mudam de tamanho".into());
    }
    Ok(())
}

fn destructive(d: &Disk, p: &Part) -> Check {
    base(d, p)?;
    if p.windows() {
        return Err("É a partição onde o Windows está instalado".into());
    }
    if pagefile(p) {
        return Err("Tem o arquivo de paginação ou hibernação do Windows".into());
    }
    Ok(())
}

fn convert_targets(d: &Disk, p: &Part) -> Result<Vec<Fs>, String> {
    destructive(d, p)?;
    let fs = p.fs().to_uppercase();
    match fs.as_str() {
        "FAT" | "FAT32" => Ok(vec![Fs::Ntfs]),
        "NTFS" if p.len > 2048 * GB => Err("Grande demais para FAT32 (máximo de 2 TB)".into()),
        "NTFS" => Ok(vec![Fs::Fat32]),
        "EXFAT" => Ok(vec![Fs::Ntfs, Fs::Fat32]),
        "" => Err("O Windows não consegue ler esta partição".into()),
        _ => Err("Só NTFS, FAT32 e exFAT podem ser convertidos".into()),
    }
}

/// Room a new partition could take from inside `p` (its free space minus a
/// cushion the file system keeps).
fn spare(p: &Part) -> u64 {
    let Some(v) = &p.vol else { return 0 };
    let keep = (v.size / 10).max(512 * MB);
    align_down(v.free.saturating_sub(keep))
}

fn can_create_from(d: &Disk, p: &Part) -> Check {
    base(d, p)?;
    if !p.is_ntfs() {
        return Err("Escolha um espaço não alocado, ou uma partição NTFS com espaço livre".into());
    }
    if spare(p) < 64 * MB {
        return Err("A partição não tem espaço livre suficiente".into());
    }
    Ok(())
}

/// What `p` can be merged with: (title, detail, plan ops).
struct Cand {
    title: String,
    detail: String,
    ops: Vec<Op>,
    warn: Option<String>,
}

fn folder_for(p: &Part) -> String {
    let t: String = p.title().chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect();
    format!("Arquivos de {}", t.trim())
}

fn merge_cands(d: &Disk, i: usize) -> Vec<Cand> {
    let p = &d.parts[i];
    let mut out = Vec::new();
    let (before, after) = d.room(i);
    let mv = movable(p).is_ok();
    let n = d.index;
    let span_end = p.end() + after;
    if after > 0 {
        out.push(Cand {
            title: format!("{} não alocados à direita", format_size(after)),
            detail: format!("{} cresce para {}", p.title(), format_size(p.len + after)),
            ops: vec![Op::Resize { disk: n, offset: p.offset, new_offset: p.offset, new_size: p.len + after }],
            warn: None,
        });
    }
    if before > 0 && mv {
        let total = before + p.len + after;
        out.push(Cand {
            title: format!("{} não alocados à esquerda", format_size(before)),
            detail: format!("{} é movida para o início do espaço e cresce para {}", p.title(), format_size(total)),
            ops: vec![Op::Resize { disk: n, offset: p.offset, new_offset: p.offset - before, new_size: total }],
            warn: Some("Os dados da partição são copiados para a nova posição.".into()),
        });
    }
    // Neighbouring partitions (only free space in between).
    let prev = d.parts.iter().filter(|q| q.kind != Kind::Extended && q.end() <= p.offset).max_by_key(|q| q.end());
    let next = d.parts.iter().filter(|q| q.kind != Kind::Extended && q.offset >= p.end()).min_by_key(|q| q.offset);
    for (q, left) in [(prev, true), (next, false)] {
        let Some(q) = q else { continue };
        if base(d, q).is_err() || q.windows() || pagefile(q) || q.vol.as_ref().is_none_or(|v| v.fs.is_empty()) {
            continue;
        }
        if left && !mv {
            continue;
        }
        let qi = d.parts.iter().position(|x| x.offset == q.offset).unwrap();
        let (qb, qa) = d.room(qi);
        let (start, end) = if left { (q.offset - qb, span_end) } else { (p.offset - if mv { before } else { 0 }, q.end() + qa) };
        let (start, end) = (if left { start } else { p.offset.min(start) }, end);
        let start = if mv { start } else { p.offset };
        let used = q.used();
        let fits = used + 64 * MB <= p.vol.as_ref().map(|v| v.free).unwrap_or(0);
        out.push(Cand {
            title: format!("{} · {}", q.title(), format_size(q.len)),
            detail: format!(
                "Os {} de arquivos de {} vão para a pasta “{}” em {}, que cresce para {}",
                format_size(used),
                q.title(),
                folder_for(q),
                p.title(),
                format_size(end - start)
            ),
            ops: vec![
                Op::CopyInto { disk: n, from: q.offset, into: p.offset, folder: folder_for(q) },
                Op::Delete { disk: n, offset: q.offset },
                Op::Resize { disk: n, offset: p.offset, new_offset: start, new_size: end - start },
            ],
            warn: Some(if fits {
                format!("{} é excluída depois que a cópia terminar.", q.title())
            } else {
                format!("Não há espaço livre em {} para os arquivos de {}.", p.title(), q.title())
            })
            .filter(|_| true),
        });
        if !fits {
            out.last_mut().unwrap().ops.clear();
        }
    }
    out
}

fn can_merge(d: &Disk, i: usize) -> Check {
    let p = &d.parts[i];
    base(d, p)?;
    if !p.is_ntfs() {
        return Err("Só partições NTFS podem crescer para receber a mesclagem".into());
    }
    if merge_cands(d, i).is_empty() {
        return Err("Não há partição ou espaço livre vizinho para mesclar".into());
    }
    Ok(())
}

// --- Painting --------------------------------------------------------------------

fn fs_color(pal: &Palette, p: &Part) -> Color32 {
    match (p.kind, p.fs().to_uppercase().as_str()) {
        (Kind::Efi | Kind::Msr | Kind::Recovery, _) => Color32::from_rgb(150, 128, 214),
        (Kind::Linux | Kind::LinuxSwap, _) => Color32::from_rgb(236, 140, 64),
        (_, "NTFS") => pal.accent,
        (_, "FAT32" | "FAT" | "EXFAT") => Color32::from_rgb(32, 170, 150),
        (_, "") => pal.text_3,
        _ => Color32::from_rgb(214, 170, 50),
    }
}

fn label(ui: &mut Ui, text: impl Into<String>, font: egui::FontId, color: Color32) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).font(font).color(color)).truncate())
}

fn wrap(ui: &mut Ui, text: impl Into<String>, font: egui::FontId, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).font(font).color(color)).wrap());
}

fn block(pal: &Palette) -> egui::Frame {
    egui::Frame::new().fill(pal.input_bg).corner_radius(cr(sp::R_LG)).inner_margin(sp::S2 as i8)
}

fn hatch(painter: &egui::Painter, r: Rect, color: Color32) {
    let p = painter.with_clip_rect(r);
    let mut x = r.min.x - r.height();
    while x < r.max.x {
        p.line_segment([pos2(x, r.max.y), pos2(x + r.height(), r.min.y)], Stroke::new(1.0, color));
        x += 7.0;
    }
}

/// Widths for segments: proportional, with a readable minimum.
fn widths(lens: &[u64], total_w: f32, gap: f32) -> Vec<f32> {
    let n = lens.len().max(1) as f32;
    let avail = (total_w - gap * (n - 1.0)).max(0.0);
    let min = (avail / n).min(72.0);
    let sum: u64 = lens.iter().sum::<u64>().max(1);
    lens.iter().map(|&l| min + (avail - min * n) * l as f32 / sum as f32).collect()
}

fn paint_part(ui: &Ui, pal: &Palette, ty: Type, r: Rect, p: &Part, selected: bool, hovered: bool) {
    let c = fs_color(pal, p);
    let painter = ui.painter();
    painter.rect_filled(r, cr(sp::R_MD), c.gamma_multiply(if pal.dark { 0.16 } else { 0.12 }));
    if p.vol.as_ref().is_some_and(|v| v.size > 0) {
        let f = p.used() as f32 / p.len.max(1) as f32;
        let ur = Rect::from_min_max(r.min, pos2(r.min.x + r.width() * f.clamp(0.0, 1.0), r.max.y));
        painter.with_clip_rect(ur).rect_filled(r, cr(sp::R_MD), c.gamma_multiply(if pal.dark { 0.32 } else { 0.26 }));
    }
    painter.with_clip_rect(Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 4.0))).rect_filled(r, cr(sp::R_MD), c);
    let tw = r.width() - sp::S1 * 2.0;
    if tw > 16.0 {
        widgets::text_left(painter, pos2(r.min.x + sp::S1, r.min.y + 22.0), &p.title(), ty.caption_strong(), pal.text, tw);
        widgets::text_left(painter, pos2(r.min.x + sp::S1, r.min.y + 41.0), &format!("{} · {}", format_size(p.len), p.fs_name()), ty.caption(), pal.text_2, tw);
    }
    if selected {
        painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    } else if hovered {
        painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, pal.text_3), egui::StrokeKind::Inside);
    }
}

fn paint_free(ui: &Ui, pal: &Palette, ty: Type, r: Rect, len: u64, selected: bool, hovered: bool) {
    let painter = ui.painter();
    hatch(painter, r.shrink(1.0), pal.separator);
    painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
    let tw = r.width() - sp::S1 * 2.0;
    if tw > 16.0 {
        widgets::text_left(painter, pos2(r.min.x + sp::S1, r.min.y + 22.0), "Não alocado", ty.caption_strong(), pal.text_2, tw);
        widgets::text_left(painter, pos2(r.min.x + sp::S1, r.min.y + 41.0), &format_size(len), ty.caption(), pal.text_3, tw);
    }
    if selected {
        painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    } else if hovered {
        painter.rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, pal.text_3), egui::StrokeKind::Inside);
    }
}

/// Clickable map of one disk; returns a clicked selection.
fn disk_map(ui: &mut Ui, pal: &Palette, ty: Type, d: &Disk, sel: Option<(u32, Sel)>) -> Option<Sel> {
    let segs = d.segments();
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, MAP_H), Sense::hover());
    if segs.is_empty() {
        ui.painter().rect_stroke(rect, cr(sp::R_MD), Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Disco não inicializado", ty.caption(), pal.text_3);
        return None;
    }
    let lens: Vec<u64> = segs
        .iter()
        .map(|s| match s {
            Seg::Part(i) => d.parts[*i].len,
            Seg::Free { len, .. } => *len,
        })
        .collect();
    let gap = 4.0;
    let ws = widths(&lens, w, gap);
    let mut x = rect.min.x;
    let mut clicked = None;
    for (s, sw) in segs.iter().zip(ws) {
        let r = Rect::from_min_size(pos2(x, rect.min.y), vec2(sw, MAP_H));
        x += sw + gap;
        let id = Id::unique(("disk-seg", d.index, format!("{s:?}")));
        let resp = ui.interact(r, id, Sense::click());
        let (key, tip) = match s {
            Seg::Part(i) => {
                let p = &d.parts[*i];
                (Sel::Part(p.offset), format!("{}\n{} · {} · {} usados", p.title(), p.fs_name(), format_size(p.len), format_size(p.used())))
            }
            Seg::Free { offset, len } => (Sel::Free(*offset), format!("Espaço não alocado\n{}", format_size(*len))),
        };
        let on = sel == Some((d.index, key));
        match s {
            Seg::Part(i) => paint_part(ui, pal, ty, r, &d.parts[*i], on, resp.hovered()),
            Seg::Free { len, .. } => paint_free(ui, pal, ty, r, *len, on, resp.hovered()),
        }
        if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            clicked = Some(key);
        }
    }
    clicked
}

fn fs_pills(ui: &mut Ui, pal: &Palette, ty: Type, fs: &mut Fs, options: &[Fs]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(sp::HALF, sp::HALF);
        for f in options {
            let on = *fs == *f;
            let font = ty.body();
            let tw = ui.painter().layout_no_wrap(f.name().into(), font.clone(), pal.text).size().x;
            let (r, resp) = ui.allocate_exact_size(vec2(tw + sp::S3, sp::S4), Sense::click());
            let fill = if on { pal.accent } else if resp.hovered() { pal.pressed } else { pal.elevated };
            ui.painter().rect_filled(r, cr(sp::R_MD), fill);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, f.name(), font, if on { Color32::WHITE } else { pal.text });
            if resp.on_hover_text(f.hint()).clicked() {
                *fs = *f;
            }
        }
    });
}

/// Size editor in GB; keeps the value inside [min, max] and on MB steps.
fn size_field(ui: &mut Ui, bytes: &mut u64, min: u64, max: u64) -> bool {
    let mut gb = *bytes as f64 / GB as f64;
    let r = ui.add(
        egui::DragValue::new(&mut gb)
            .range(min as f64 / GB as f64..=max as f64 / GB as f64)
            .speed((max as f64 / GB as f64 / 400.0).max(0.01))
            .fixed_decimals(2)
            .suffix(" GB"),
    );
    if r.changed() {
        let v = (gb * GB as f64) as u64;
        *bytes = if v >= max { max } else { (v / MB * MB).clamp(min, max) };
        return true;
    }
    false
}

fn text_field(ui: &mut Ui, pal: &Palette, ty: Type, text: &mut String, max: usize, hint: &str) {
    if text.chars().count() > max {
        *text = text.chars().take(max).collect();
    }
    ui.add(
        egui::TextEdit::singleline(text)
            .font(ty.body())
            .text_color(pal.text)
            .background_color(pal.input_bg)
            .hint_text(hint)
            .char_limit(max)
            .margin(egui::Margin::symmetric(sp::S1 as i8, sp::HALF as i8))
            .desired_width(260.0),
    );
}

fn field_row(ui: &mut Ui, pal: &Palette, ty: Type, name: &str, content: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(150.0, sp::S4), Sense::hover());
        widgets::text_left(ui.painter(), r.left_center(), name, ty.body(), pal.text_2, 150.0);
        content(ui);
    });
    ui.add_space(sp::S1);
}

fn note(ui: &mut Ui, pal: &Palette, ty: Type, text: &str, danger: bool) {
    let c = if danger { pal.danger } else { pal.text_2 };
    egui::Frame::new()
        .fill(if danger { pal.danger.gamma_multiply(0.12) } else { pal.elevated })
        .corner_radius(cr(sp::R_MD))
        .inner_margin(egui::Margin::symmetric(sp::S2 as i8, sp::S1 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::ICON, 18.0), Sense::hover());
                icons::paint(ui.painter(), Icon::InfoCircle, Rect::from_min_size(r.min + vec2(0.0, 1.0), vec2(sp::ICON, sp::ICON)), c);
                ui.add_space(sp::HALF);
                wrap(ui, text, ty.body(), c);
            });
        });
    ui.add_space(sp::S1);
}

// --- Panel -------------------------------------------------------------------------

pub fn panel(app: &mut App, ctx: &egui::Context) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let hwnd = app.hwnd;
    let mut st = std::mem::take(&mut app.disk_ui);
    if !st.loaded && st.loading.is_none() {
        st.refresh(ctx);
    }
    st.poll();
    // A format that Windows refused without admin: redo it with the prompt.
    if let Some(run) = &st.run {
        let retry = {
            let s = run.status.lock().unwrap();
            s.done && s.admin
        };
        if retry {
            let plan = run.plan.clone();
            st.run = None;
            match disk::launch(plan, hwnd, ctx.clone()) {
                Ok(r) => st.run = Some(r),
                Err(e) => st.error = Some(e),
            }
        }
    }
    if let Some(l) = st.leave.take() {
        app.leave_drive(l);
    }
    let mut close = false;
    let screen = ctx.content_rect();
    let max_h = (screen.height() - sp::S6 * 2.0).max(360.0);

    let modal = egui::Modal::new(Id::unique("disk-panel"))
        .backdrop_color(Color32::from_black_alpha(if pal.dark { 120 } else { 70 }))
        .frame(
            egui::Frame::new()
                .fill(pal.elevated)
                .corner_radius(cr(sp::R_XL))
                .inner_margin(sp::S3 as i8)
                .stroke(Stroke::new(1.0, pal.elevated_border)),
        )
        .show(ctx, |ui| {
            let w = W.min(screen.width() - sp::S6 * 2.0);
            ui.set_width(w);
            ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);

            // Header
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::S5, sp::S5), Sense::hover());
                ui.painter().rect_filled(r, cr(sp::R_MD), pal.accent.gamma_multiply(0.18));
                icons::paint_centered(ui.painter(), Icon::HardDrive, r, sp::ICON + 4.0, pal.accent);
                ui.add_space(sp::HALF);
                ui.vertical(|ui| {
                    label(ui, "Gerenciador de partições", ty.title(), pal.text);
                    ui.add_space(2.0);
                    label(ui, "Redimensione, mova, mescle, crie, formate e converta partições", ty.caption(), pal.text_3);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if widgets::icon_button(ui, &pal, Icon::X, "Fechar (Esc)", false).clicked() {
                        close = true;
                    }
                    let busy = st.running() || st.loading.is_some();
                    if widgets::icon_button_sized(ui, &pal, Icon::Refresh, "Atualizar", false, !busy).clicked() && !busy {
                        st.refresh(ui.ctx());
                    }
                });
            });
            ui.add_space(sp::S2);

            if st.run.is_some() {
                run_view(&mut st, ui, &pal, ty);
            } else if st.dialog.is_some() {
                dialog_view(&mut st, ui, &pal, ty, hwnd, max_h);
            } else {
                main_view(&mut st, ui, &pal, ty, max_h);
            }

            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                if st.dialog.is_some() && st.run.is_none() {
                    st.dialog = None;
                    st.error = None;
                } else {
                    close = true;
                }
            }
        });
    if modal.should_close() && st.dialog.is_none() {
        close = true;
    }
    if close {
        app.disk_open = false;
        // Finished runs are cleared; a running one keeps going and shows
        // again when the window is reopened.
        if !st.running() {
            st.run = None;
            st.dialog = None;
            st.loaded = false;
        }
    }
    app.disk_ui = st;
}

fn main_view(st: &mut DiskUi, ui: &mut Ui, pal: &Palette, ty: Type, max_h: f32) {
    let slow = st.loading_since.is_some_and(|t| t.elapsed().as_secs() >= 8);
    if st.disks.is_empty() {
        block(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let t = match (&st.loading, &st.error) {
                (Some(_), _) if slow => "Lendo os discos… algum disco está demorando para responder.",
                (Some(_), _) => "Lendo os discos…",
                (None, Some(e)) => e.as_str(),
                (None, None) => "Nenhum disco encontrado",
            };
            label(ui, t, ty.body(), pal.text_2);
        });
        if st.loading.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
        return;
    }
    if let Some(e) = &st.error {
        note(ui, pal, ty, e, true);
        ui.add_space(sp::S1);
    }
    let mut clicked = None;
    egui::ScrollArea::vertical().max_height(max_h - 300.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.set_max_width(ui.available_width() - sp::S2);
        ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
        for d in &st.disks {
            block(pal).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let icon = if d.bus == "USB" || d.removable { Icon::FlashDrive } else { Icon::HardDrive };
                    let (r, _) = ui.allocate_exact_size(vec2(sp::ICON, sp::S3), Sense::hover());
                    icons::paint_centered(ui.painter(), icon, r, sp::ICON, pal.text_2);
                    ui.add_space(sp::HALF);
                    label(ui, d.title(), ty.body_strong(), pal.text);
                    let mut detail = vec![format_size(d.size), d.style_name().to_string()];
                    if !d.bus.is_empty() {
                        detail.insert(0, d.bus.clone());
                    }
                    label(ui, detail.join(" · "), ty.caption(), pal.text_3);
                    if d.system {
                        ui.add_space(sp::HALF);
                        tag(ui, pal, ty, "Windows");
                    }
                });
                ui.add_space(sp::S1);
                if let Some(s) = disk_map(ui, pal, ty, d, st.sel) {
                    clicked = Some((d.index, s));
                }
            });
            ui.add_space(sp::S1);
        }
        ui.add_space(sp::HALF);
        ui.horizontal(|ui| {
            for (c, t) in [
                (pal.accent, "NTFS"),
                (Color32::from_rgb(32, 170, 150), "FAT32 / exFAT"),
                (Color32::from_rgb(236, 140, 64), "Linux"),
                (Color32::from_rgb(150, 128, 214), "Sistema"),
            ] {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                ui.painter().rect_filled(Rect::from_center_size(r.center(), vec2(10.0, 10.0)), cr(3), c);
                label(ui, t, ty.caption(), pal.text_3);
                ui.add_space(sp::S1);
            }
            label(ui, "Parte mais escura = espaço usado", ty.caption(), pal.text_3);
        });
    });
    if let Some(c) = clicked {
        st.sel = Some(c);
    }

    // Selection details + actions.
    ui.add_space(sp::S2);
    widgets::hairline(ui.painter(), pos2(ui.max_rect().min.x, ui.cursor().min.y), pos2(ui.max_rect().max.x, ui.cursor().min.y), pal.separator);
    ui.add_space(sp::S2);
    actions(st, ui, pal, ty);
}

fn tag(ui: &mut Ui, pal: &Palette, ty: Type, text: &str) {
    let font = ty.caption_strong();
    let tw = ui.painter().layout_no_wrap(text.into(), font.clone(), pal.text).size().x;
    let (r, _) = ui.allocate_exact_size(vec2(tw + sp::S2, 20.0), Sense::hover());
    ui.painter().rect_filled(r, cr(sp::R_SM), pal.accent.gamma_multiply(0.18));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, text, font, pal.accent);
}

fn action_button(ui: &mut Ui, pal: &Palette, ty: Type, icon: Icon, text: &str, check: &Check, danger: bool) -> bool {
    let r = ui.add_enabled_ui(check.is_ok(), |ui| widgets::icon_text_button(ui, pal, ty, icon, text, danger)).inner;
    match check {
        Ok(()) => r.clicked(),
        Err(why) => {
            r.on_disabled_hover_text(why);
            false
        }
    }
}

fn actions(st: &mut DiskUi, ui: &mut Ui, pal: &Palette, ty: Type) {
    let Some((di, sel)) = st.sel else {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(sp::ICON, sp::S4), Sense::hover());
            icons::paint_centered(ui.painter(), Icon::InfoCircle, r, sp::ICON, pal.text_3);
            ui.add_space(sp::HALF);
            label(ui, "Clique numa partição ou num espaço não alocado para ver o que dá para fazer.", ty.body(), pal.text_2);
        });
        ui.add_space(sp::S1);
        label(ui, "Faça backup dos arquivos importantes antes de alterar partições.", ty.caption(), pal.text_3);
        return;
    };
    let Some(d) = st.disk(di).cloned() else { return };
    let mut open = None;
    match sel {
        Sel::Free(off) => {
            let len = d.segments().iter().find_map(|s| match s {
                Seg::Free { offset, len } if *offset == off => Some(*len),
                _ => None,
            });
            let Some(len) = len else { return };
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    label(ui, format!("Espaço não alocado · {}", format_size(len)), ty.body_strong(), pal.text);
                    label(ui, format!("Disco {}", d.index), ty.caption(), pal.text_3);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ok: Check = if d.dynamic { Err("Discos dinâmicos não são suportados".into()) } else { Ok(()) };
                    if action_button(ui, pal, ty, Icon::Plus, "Criar partição", &ok, false) {
                        open = Some(Dialog::Create { disk: di, at: off, max: len, size: len, fs: Fs::Ntfs, label: String::new(), from: None });
                    }
                });
            });
            ui.add_space(sp::S1);
            label(ui, "Para juntar este espaço a uma partição vizinha, selecione a partição e use Mesclar.", ty.caption(), pal.text_3);
        }
        Sel::Part(off) => {
            let Some(i) = d.parts.iter().position(|p| p.offset == off && p.kind != Kind::Extended) else { return };
            let p = d.parts[i].clone();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    label(ui, p.title(), ty.body_strong(), pal.text);
                    let mut bits = vec![p.fs_name(), format_size(p.len)];
                    if p.vol.as_ref().is_some_and(|v| v.size > 0) {
                        bits.push(format!("{} usados", format_size(p.used())));
                    }
                    if p.kind != Kind::Data {
                        bits.push(p.kind.name().to_string());
                    }
                    label(ui, bits.join(" · "), ty.caption(), pal.text_3);
                });
            });
            ui.add_space(sp::S1);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(sp::HALF, sp::HALF);
                if action_button(ui, pal, ty, Icon::PartResize, "Redimensionar/Mover", &can_resize(&d, i), false) {
                    open = Some(Dialog::Resize { disk: di, offset: off, new_off: off, size: p.len, drag: None });
                }
                if action_button(ui, pal, ty, Icon::PartMerge, "Mesclar", &can_merge(&d, i), false) {
                    open = Some(Dialog::Merge { disk: di, offset: off, pick: 0 });
                }
                if action_button(ui, pal, ty, Icon::Plus, "Criar partição", &can_create_from(&d, &p), false) {
                    let max = spare(&p);
                    open = Some(Dialog::Create { disk: di, at: off, max, size: (max / 2 / MB * MB).max(64 * MB).min(max), fs: Fs::Ntfs, label: String::new(), from: Some(off) });
                }
                let targets = convert_targets(&d, &p);
                if action_button(ui, pal, ty, Icon::PartConvert, "Converter", &targets.clone().map(|_| ()), false) {
                    open = Some(Dialog::Convert { disk: di, offset: off, to: targets.unwrap()[0] });
                }
                if action_button(ui, pal, ty, Icon::Brush, "Formatar", &destructive(&d, &p), false) {
                    open = Some(format_dialog(di, &p));
                }
                if action_button(ui, pal, ty, Icon::Trash2, "Excluir", &destructive(&d, &p), true) {
                    open = Some(Dialog::Delete { disk: di, offset: off, sure: false });
                }
            });
        }
    }
    if open.is_some() {
        st.dialog = open;
        st.error = None;
    }
}

// --- Dialogs -----------------------------------------------------------------------

fn dialog_title(ui: &mut Ui, pal: &Palette, ty: Type, title: &str, sub: &str) {
    label(ui, title, ty.heading(), pal.text);
    ui.add_space(2.0);
    label(ui, sub, ty.caption(), pal.text_3);
    ui.add_space(sp::S2);
}

/// Interactive bar for move/resize: the partition inside its free span.
fn resize_bar(ui: &mut Ui, pal: &Palette, ty: Type, p: &Part, lo: u64, hi: u64, new_off: &mut u64, size: &mut u64, drag: &mut Option<(Grab, u64, u64)>, min: u64, can_move: bool, can_size: bool) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 72.0), Sense::hover());
    let span = (hi - lo).max(1) as f32;
    let x = |b: u64| rect.min.x + (b - lo) as f32 / span * w;
    hatch(ui.painter(), rect.shrink(1.0), pal.separator);
    ui.painter().rect_stroke(rect, cr(sp::R_MD), Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
    let br = Rect::from_min_max(pos2(x(*new_off), rect.min.y), pos2(x(*new_off + *size).max(x(*new_off) + 6.0), rect.max.y));
    let c = fs_color(pal, p);
    ui.painter().rect_filled(br, cr(sp::R_MD), c.gamma_multiply(0.30));
    let used_w = (p.used().min(*size) as f32 / span * w).min(br.width());
    ui.painter().rect_filled(Rect::from_min_size(br.min, vec2(used_w, br.height())), cr(sp::R_MD), c.gamma_multiply(0.45));
    ui.painter().rect_stroke(br, cr(sp::R_MD), Stroke::new(2.0, c), egui::StrokeKind::Inside);
    if br.width() > 60.0 {
        ui.painter().text(br.center() - vec2(0.0, 8.0), Align2::CENTER_CENTER, p.title(), ty.caption_strong(), pal.text);
        ui.painter().text(br.center() + vec2(0.0, 10.0), Align2::CENTER_CENTER, format_size(*size), ty.caption(), pal.text_2);
    }
    let edge = 8.0;
    let zones = [
        (Grab::Left, Rect::from_min_max(pos2(br.min.x - edge / 2.0, br.min.y), pos2(br.min.x + edge, br.max.y)), can_move && can_size),
        (Grab::Right, Rect::from_min_max(pos2(br.max.x - edge, br.min.y), pos2(br.max.x + edge / 2.0, br.max.y)), can_size),
        (Grab::Body, br.shrink2(vec2(edge, 0.0)), can_move),
    ];
    for (g, zr, on) in zones {
        if !on {
            continue;
        }
        let resp = ui.interact(zr, Id::unique(("resize-grab", g as u8)), Sense::drag());
        let cursor = if g == Grab::Body { egui::CursorIcon::Grab } else { egui::CursorIcon::ResizeHorizontal };
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(if resp.dragged() && g == Grab::Body { egui::CursorIcon::Grabbing } else { cursor });
        }
        if g != Grab::Body {
            let hx = if g == Grab::Left { br.min.x + 3.0 } else { br.max.x - 3.0 };
            ui.painter().line_segment([pos2(hx, br.center().y - 10.0), pos2(hx, br.center().y + 10.0)], Stroke::new(2.0, c));
        }
        if resp.drag_started() {
            *drag = Some((g, *new_off, *size));
        }
        if resp.dragged() {
            if let Some((g0, off0, size0)) = *drag {
                let total = resp.total_drag_delta().map(|v| v.x).unwrap_or(0.0);
                let d = (total / w * span) as i64 / MB as i64 * MB as i64;
                let shift = |v: u64| (v as i64 + d).max(0) as u64;
                match g0 {
                    Grab::Body => *new_off = shift(off0).clamp(lo, hi - size0),
                    Grab::Right => *size = shift(size0).clamp(min, hi - off0),
                    Grab::Left => {
                        let end = off0 + size0;
                        *new_off = shift(off0).clamp(lo, end - min);
                        *size = end - *new_off;
                    }
                }
            }
        }
        if resp.drag_stopped() {
            *drag = None;
        }
    }
    // Snap a moved start to 1 MB.
    if *new_off != p.offset && *new_off % MB != 0 {
        *new_off = align_up(*new_off).min(hi - *size);
    }
}

fn dialog_view(st: &mut DiskUi, ui: &mut Ui, pal: &Palette, ty: Type, hwnd: crate::shell::Hwnd, max_h: f32) {
    let mut plan: Option<Plan> = None;
    let mut cancel = false;
    let disks = st.disks.clone();
    let find = |di: u32, off: u64| -> Option<(Disk, usize)> {
        let d = disks.iter().find(|d| d.index == di)?.clone();
        let i = d.parts.iter().position(|p| p.offset == off && p.kind != Kind::Extended)?;
        Some((d, i))
    };
    let error = st.error.clone();
    let Some(dialog) = st.dialog.as_mut() else { return };

    // (button, ops, enabled, danger)
    let mut apply: Option<(String, Vec<Op>, bool, bool)> = None;
    egui::ScrollArea::vertical().max_height(max_h - 180.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.set_max_width(ui.available_width() - sp::S2);
        ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
        match dialog {
            Dialog::Resize { disk, offset, new_off, size, drag } => {
                let Some((d, i)) = find(*disk, *offset) else { return };
                let p = &d.parts[i];
                let (before, after) = d.room(i);
                let can_move = movable(p).is_ok() && before + after > 0;
                let can_size = p.is_ntfs();
                let (lo, hi) = if can_move { (p.offset - before, p.end() + after) } else { (p.offset, p.end() + after) };
                let min = if can_size { align_up(p.used() + (p.used() / 20).max(256 * MB)).min(p.len) } else { p.len };
                dialog_title(ui, pal, ty, &format!("Redimensionar/Mover {}", p.title()), &format!("Disco {} · {} · {} usados", d.index, p.fs_name(), format_size(p.used())));
                label(ui, if can_move && can_size { "Arraste a partição para mover, ou as bordas para mudar o tamanho" } else if can_size { "Arraste a borda direita para mudar o tamanho" } else { "Arraste a partição para movê-la" }, ty.caption(), pal.text_3);
                ui.add_space(sp::S1);
                resize_bar(ui, pal, ty, p, lo, hi, new_off, size, drag, min, can_move, can_size);
                ui.add_space(sp::S2);
                let mut free_before = *new_off - lo;
                let mut free_after = hi - (*new_off + *size);
                field_row(ui, pal, ty, "Livre antes", |ui| {
                    ui.add_enabled_ui(can_move, |ui| {
                        if size_field(ui, &mut free_before, 0, hi - lo - *size) {
                            *new_off = lo + free_before;
                        }
                    });
                });
                field_row(ui, pal, ty, "Tamanho", |ui| {
                    ui.add_enabled_ui(can_size, |ui| {
                        let mut s = *size;
                        if size_field(ui, &mut s, min, hi - *new_off) {
                            *size = s;
                        }
                    });
                    if can_size {
                        label(ui, format!("mínimo estimado {}", format_size(min)), ty.caption(), pal.text_3);
                    }
                });
                field_row(ui, pal, ty, "Livre depois", |ui| {
                    ui.add_enabled_ui(can_move || can_size, |ui| {
                        if size_field(ui, &mut free_after, 0, hi - lo - if can_size { min } else { *size }) {
                            if can_size {
                                *size = (hi - free_after).saturating_sub(*new_off).max(min);
                            } else {
                                *new_off = hi - free_after - *size;
                            }
                        }
                    });
                });
                if !can_move {
                    let why = movable(p).err().unwrap_or_else(|| "Não há espaço livre antes da partição".into());
                    note(ui, pal, ty, &format!("Não dá para mover: {}. Ela pode ser reduzida ou aumentada pela direita.", why.to_lowercase()), false);
                }
                let moved = *new_off != p.offset;
                let mut changes = Vec::new();
                if moved {
                    let delta = (*new_off as i64 - p.offset as i64).unsigned_abs();
                    changes.push(format!("move {} para a {}", format_size(delta), if *new_off < p.offset { "esquerda" } else { "direita" }));
                }
                if *size != p.len {
                    let delta = (*size as i64 - p.len as i64).unsigned_abs();
                    changes.push(format!("{} {}", if *size > p.len { "aumenta" } else { "reduz" }, format_size(delta)));
                }
                if moved {
                    note(ui, pal, ty, &format!("Mover copia {} de dados para a nova posição. Não desligue o computador nem desconecte o disco até terminar: uma interrupção no meio pode corromper a partição.", format_size(p.used().min(*size))), false);
                }
                if !changes.is_empty() {
                    let summary = changes.join(" e ");
                    let mut chars = summary.chars();
                    let summary = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
                    label(ui, format!("{summary}."), ty.body(), pal.text);
                }
                apply = Some(("Aplicar".into(), vec![Op::Resize { disk: d.index, offset: p.offset, new_offset: *new_off, new_size: *size }], !changes.is_empty(), false));
            }

            Dialog::Create { disk, at, max, size, fs, label: lab, from } => {
                let Some(d) = disks.iter().find(|d| d.index == *disk).cloned() else { return };
                let src = from.and_then(|o| d.part_at(o).cloned());
                match &src {
                    Some(p) => dialog_title(ui, pal, ty, "Criar partição", &format!("Usando espaço livre de {} · até {}", p.title(), format_size(*max))),
                    None => dialog_title(ui, pal, ty, "Criar partição", &format!("Em {} não alocados no disco {}", format_size(*max), d.index)),
                }
                let min = 16 * MB;
                field_row(ui, pal, ty, "Tamanho", |ui| {
                    size_field(ui, size, min.min(*max), *max);
                    if widgets::pill_button(ui, pal, ty, "Tudo").clicked() {
                        *size = *max;
                    }
                });
                field_row(ui, pal, ty, "Sistema de arquivos", |ui| fs_pills(ui, pal, ty, fs, &Fs::ALL));
                field_row(ui, pal, ty, "Nome", |ui| text_field(ui, pal, ty, lab, fs.max_label(), "Novo volume"));
                label(ui, fs.hint(), ty.caption(), pal.text_3);
                ui.add_space(sp::S1);
                let problem = fs.size_problem(*size);
                if let Some(pr) = &problem {
                    note(ui, pal, ty, pr, true);
                }
                if fs.linux() {
                    note(ui, pal, ty, "O Windows não abre partições Ext; ela fica sem letra e é usada pelo Linux.", false);
                }
                let label_text = if lab.trim().is_empty() { "Novo volume".to_string() } else { lab.clone() };
                let ops = match &src {
                    Some(p) => {
                        // Shrink the source, then create in the freed space.
                        let i = d.parts.iter().position(|q| q.offset == p.offset).unwrap();
                        let (_, after) = d.room(i);
                        let region_end = align_down(p.end() + after);
                        let new_off = align_down(region_end - *size).max(p.offset + MB);
                        let new_len = new_off - p.offset;
                        note(ui, pal, ty, &format!("{} fica com {}, e a nova partição ocupa o fim dela.", p.title(), format_size(new_len)), false);
                        vec![
                            Op::Resize { disk: d.index, offset: p.offset, new_offset: p.offset, new_size: new_len },
                            Op::Create { disk: d.index, offset: new_off, size: region_end - new_off, fs: *fs, label: label_text },
                        ]
                    }
                    None => vec![Op::Create { disk: d.index, offset: *at, size: (*size).min(*max) / MB * MB, fs: *fs, label: label_text }],
                };
                apply = Some(("Criar".into(), ops, problem.is_none() && *size >= min, false));
            }

            Dialog::Merge { disk, offset, pick } => {
                let Some((d, i)) = find(*disk, *offset) else { return };
                let p = &d.parts[i];
                dialog_title(ui, pal, ty, &format!("Mesclar com {}", p.title()), &format!("{} recebe o espaço e, se for uma partição, os arquivos dela", p.title()));
                let cands = merge_cands(&d, i);
                if *pick >= cands.len() {
                    *pick = 0;
                }
                for (k, c) in cands.iter().enumerate() {
                    let on = *pick == k;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
                    let fill = if on { pal.accent.gamma_multiply(0.14) } else if resp.hovered() { pal.hover } else { pal.elevated };
                    ui.painter().rect_filled(r, cr(sp::R_MD), fill);
                    if on {
                        ui.painter().rect_stroke(r, cr(sp::R_MD), Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
                    }
                    let cc = pos2(r.min.x + sp::S2, r.center().y);
                    ui.painter().circle_stroke(cc, 7.0, Stroke::new(1.5, if on { pal.accent } else { pal.text_3 }));
                    if on {
                        ui.painter().circle_filled(cc, 3.5, pal.accent);
                    }
                    let tx = r.min.x + sp::S4;
                    widgets::text_left(ui.painter(), pos2(tx, r.center().y - 9.0), &c.title, ty.body_strong(), pal.text, r.max.x - tx - sp::S1);
                    widgets::text_left(ui.painter(), pos2(tx, r.center().y + 10.0), &c.detail, ty.caption(), pal.text_2, r.max.x - tx - sp::S1);
                    if resp.clicked() {
                        *pick = k;
                    }
                    ui.add_space(sp::HALF);
                }
                ui.add_space(sp::S1);
                if let Some(c) = cands.get(*pick) {
                    if let Some(w) = &c.warn {
                        note(ui, pal, ty, w, c.ops.is_empty());
                    }
                    if c.ops.iter().any(|o| matches!(o, Op::Resize { offset, new_offset, .. } if offset != new_offset)) {
                        note(ui, pal, ty, "A partição precisa ser movida: os dados são copiados para a nova posição. Não desligue o computador até terminar.", false);
                    }
                    apply = Some(("Mesclar".into(), c.ops.clone(), !c.ops.is_empty(), false));
                }
            }

            Dialog::Format { disk, offset, fs, label: lab, sure } => {
                let Some((d, i)) = find(*disk, *offset) else { return };
                let p = &d.parts[i];
                dialog_title(ui, pal, ty, &format!("Formatar {}", p.title()), &format!("Disco {} · {} · {}", d.index, p.fs_name(), format_size(p.len)));
                field_row(ui, pal, ty, "Sistema de arquivos", |ui| fs_pills(ui, pal, ty, fs, &Fs::ALL));
                field_row(ui, pal, ty, "Nome", |ui| text_field(ui, pal, ty, lab, fs.max_label(), "Novo volume"));
                label(ui, fs.hint(), ty.caption(), pal.text_3);
                ui.add_space(sp::S1);
                let problem = fs.size_problem(p.len);
                if let Some(pr) = &problem {
                    note(ui, pal, ty, pr, true);
                }
                if *fs == Fs::Fat32 && p.len > 32 * GB {
                    note(ui, pal, ty, "O Windows não formata FAT32 acima de 32 GB; o NeXFiles grava o FAT32 por conta própria.", false);
                }
                let used = if p.vol.as_ref().is_some_and(|v| v.size > 0) { format!(" ({} usados)", format_size(p.used())) } else { String::new() };
                ui.horizontal(|ui| {
                    ui.checkbox(sure, "");
                    wrap(ui, format!("Entendo que todos os arquivos de {}{used} serão apagados", p.title()), ty.body(), pal.text);
                });
                let lab2 = if lab.trim().is_empty() { "Novo volume".to_string() } else { lab.clone() };
                apply = Some(("Formatar".into(), vec![Op::Format { disk: d.index, offset: p.offset, fs: *fs, label: lab2 }], *sure && problem.is_none(), true));
            }

            Dialog::Delete { disk, offset, sure } => {
                let Some((d, i)) = find(*disk, *offset) else { return };
                let p = &d.parts[i];
                dialog_title(ui, pal, ty, &format!("Excluir {}", p.title()), &format!("Disco {} · {} · {}", d.index, p.fs_name(), format_size(p.len)));
                wrap(ui, "A partição some e o espaço fica não alocado, pronto para criar outra ou mesclar com uma vizinha.", ty.body(), pal.text_2);
                ui.add_space(sp::S2);
                if p.kind == Kind::Linux {
                    note(ui, pal, ty, "É uma partição Linux. Se houver um Linux instalado neste disco, ele pode parar de iniciar.", true);
                }
                ui.horizontal(|ui| {
                    ui.checkbox(sure, "");
                    wrap(ui, format!("Entendo que todos os arquivos de {} serão apagados", p.title()), ty.body(), pal.text);
                });
                apply = Some(("Excluir".into(), vec![Op::Delete { disk: d.index, offset: p.offset }], *sure, true));
            }

            Dialog::Convert { disk, offset, to } => {
                let Some((d, i)) = find(*disk, *offset) else { return };
                let p = &d.parts[i];
                dialog_title(ui, pal, ty, &format!("Converter {}", p.title()), &format!("De {} · {} usados", p.fs_name(), format_size(p.used())));
                let targets = convert_targets(&d, p).unwrap_or_default();
                field_row(ui, pal, ty, "Converter para", |ui| fs_pills(ui, pal, ty, to, &targets));
                let in_place = *to == Fs::Ntfs && p.fs().to_uppercase().starts_with("FAT");
                if in_place {
                    note(ui, pal, ty, "Conversão direta pelo Windows: os arquivos ficam onde estão, sem formatar.", false);
                } else {
                    note(
                        ui,
                        pal,
                        ty,
                        &format!(
                            "Os {} de arquivos são guardados em outra unidade com espaço livre, a partição recebe o novo sistema de arquivos e os arquivos voltam. Nada é perdido; se algo falhar, a cópia guardada continua lá.",
                            format_size(p.used())
                        ),
                        false,
                    );
                    if *to == Fs::Fat32 {
                        label(ui, "O FAT32 não guarda arquivos com 4 GB ou mais; se houver algum, a conversão não começa.", ty.caption(), pal.text_3);
                    }
                }
                apply = Some(("Converter".into(), vec![Op::Convert { disk: d.index, offset: p.offset, to: *to }], !targets.is_empty(), false));
            }
        }

        if let Some(e) = &error {
            ui.add_space(sp::S1);
            note(ui, pal, ty, e, true);
        }
    });

    // Footer, always visible under the scrolling content.
    ui.add_space(sp::S2);
    widgets::hairline(ui.painter(), pos2(ui.max_rect().min.x, ui.cursor().min.y), pos2(ui.max_rect().max.x, ui.cursor().min.y), pal.separator);
    ui.add_space(sp::S2);
    ui.horizontal(|ui| {
        let note = match &apply {
            Some((_, ops, _, _)) if ops.len() == 1 && disk::local::can(&ops[0], &st.disks).is_some() => "Pendrives e cartões são formatados aqui mesmo, sem pedir permissão.",
            _ if disk::session::ready() => "Permissão de administrador já concedida nesta sessão.",
            _ => "O Windows pede permissão de administrador só na primeira alteração da sessão.",
        };
        label(ui, note, ty.caption(), pal.text_3);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some((text, ops, enabled, danger)) = apply {
                let r = ui.add_enabled_ui(enabled, |ui| widgets::button(ui, pal, ty, &text, true, danger)).inner;
                if r.clicked() {
                    plan = Some(Plan { title: text, ops });
                }
            }
            if widgets::button(ui, pal, ty, "Cancelar", false, false).clicked() {
                cancel = true;
            }
        });
    });

    if cancel {
        st.dialog = None;
        st.error = None;
    }
    if let Some(mut plan) = plan {
        plan.title = plan.ops.first().map(|o| o.describe()).unwrap_or_default();
        if let Some(l) = plan.ops.iter().find_map(|op| match op {
            Op::Format { disk, offset, .. } => st.disk(*disk).and_then(|d| d.part_at(*offset)).and_then(|p| p.vol.as_ref()).and_then(|v| v.letter),
            _ => None,
        }) {
            st.leave = Some(l);
        }
        // Pendrives and memory cards format right here, without the prompt.
        let local = disk::local::launch(&plan, &st.disks, ui.ctx().clone());
        match local.map(Ok).unwrap_or_else(|| disk::launch(plan, hwnd, ui.ctx().clone())) {
            Ok(run) => {
                st.run = Some(run);
                st.error = None;
            }
            Err(e) => st.error = Some(e),
        }
    }
}

fn run_view(st: &mut DiskUi, ui: &mut Ui, pal: &Palette, ty: Type) {
    let Some(run) = &st.run else { return };
    let s = run.status.lock().unwrap().clone();
    let ops = run.plan.ops.clone();
    let title = if !s.done {
        "Aplicando alterações…"
    } else if s.error.is_some() {
        "A operação não foi concluída"
    } else {
        "Pronto"
    };
    label(ui, title, ty.heading(), if s.done && s.error.is_some() { pal.danger } else { pal.text });
    ui.add_space(sp::S2);
    block(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (k, op) in ops.iter().enumerate() {
            let state = if s.done && s.error.is_none() || k < s.step {
                0 // done
            } else if k == s.step {
                if s.error.is_some() { 2 } else { 1 }
            } else {
                3
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::ICON, sp::S4), Sense::hover());
                match state {
                    0 => icons::paint_centered(ui.painter(), Icon::TickCircle, r, sp::ICON, Color32::from_rgb(52, 199, 123)),
                    1 => {
                        let t = ui.input(|i| i.time) as f32;
                        let c = r.center();
                        ui.painter().circle_stroke(c, 6.5, Stroke::new(2.0, pal.track));
                        let a0 = t * 5.0;
                        let pts: Vec<_> = (0..12).map(|j| {
                            let a = a0 + j as f32 * 0.13;
                            c + vec2(a.cos(), a.sin()) * 6.5
                        }).collect();
                        ui.painter().add(egui::Shape::line(pts, Stroke::new(2.0, pal.accent)));
                        ui.ctx().request_repaint();
                    }
                    2 => icons::paint_centered(ui.painter(), Icon::X, r, sp::ICON, pal.danger),
                    _ => {
                        ui.painter().circle_stroke(r.center(), 6.5, Stroke::new(1.5, pal.text_3));
                    }
                }
                ui.add_space(sp::HALF);
                label(ui, op.describe(), ty.body(), if state == 3 { pal.text_3 } else { pal.text });
            });
        }
    });
    ui.add_space(sp::S2);
    if !s.done {
        label(ui, &s.text, ty.body(), pal.text_2);
        ui.add_space(sp::S1);
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        ui.painter().rect_filled(r, cr(3), pal.track);
        if s.frac >= 0.0 {
            let w = (r.width() * s.frac).max(3.0);
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(w, r.height())), cr(3), pal.accent);
            ui.add_space(sp::HALF);
            label(ui, format!("{:.0}%", s.frac * 100.0), ty.caption(), pal.text_3);
        } else {
            let t = ui.input(|i| i.time) as f32;
            let pos = (t * 0.8).fract();
            let w = r.width() * 0.25;
            let x0 = r.min.x - w + (r.width() + w) * pos;
            ui.painter().with_clip_rect(r).rect_filled(Rect::from_min_size(pos2(x0, r.min.y), vec2(w, r.height())), cr(3), pal.accent);
            ui.ctx().request_repaint();
        }
        ui.add_space(sp::S2);
        note(ui, pal, ty, "Não desligue o computador nem desconecte o disco. Você pode fechar esta janela: a operação continua e o progresso aparece de novo ao reabrir.", false);
        return;
    }
    if let Some(e) = &s.error {
        note(ui, pal, ty, e, true);
    }
    for n in &s.notes {
        label(ui, format!("• {n}"), ty.body(), pal.text_2);
    }
    ui.add_space(sp::S2);
    let mut finish = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if widgets::button(ui, pal, ty, "Concluir", true, false).clicked() {
            finish = true;
        }
    });
    if finish {
        st.run = None;
        st.dialog = None;
        st.refresh(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Style, Vol};

    fn part(n: u32, off: u64, len: u64, fs: &str, used: u64) -> Part {
        Part {
            number: n,
            offset: off,
            len,
            kind: Kind::Data,
            logical: false,
            vol: Some(Vol { guid: format!("v{n}"), letter: Some((b'D' + n as u8) as char), fs: fs.into(), label: String::new(), size: len, free: len - used, windows: false, pagefile: false }),
        }
    }

    fn disk(parts: Vec<Part>) -> Disk {
        Disk { index: 7, model: "T".into(), bus: "USB".into(), removable: true, size: 64 * GB, sector: 512, style: Style::Gpt, usable: (MB, 64 * GB - MB), parts, system: false, dynamic: false }
    }

    #[test]
    fn merge_plans() {
        // [E: NTFS 10G][F: NTFS 10G, 1G used][free]
        let d = disk(vec![part(1, MB, 10 * GB, "NTFS", 2 * GB), part(2, MB + 10 * GB, 10 * GB, "NTFS", GB)]);
        let c = merge_cands(&d, 0);
        assert_eq!(c.len(), 1);
        assert_eq!(
            c[0].ops,
            vec![
                Op::CopyInto { disk: 7, from: MB + 10 * GB, into: MB, folder: "Arquivos de Disco local (F)".into() },
                Op::Delete { disk: 7, offset: MB + 10 * GB },
                Op::Resize { disk: 7, offset: MB, new_offset: MB, new_size: 64 * GB - 2 * MB },
            ]
        );
        // The right one can absorb the left one by moving.
        let c = merge_cands(&d, 1);
        assert!(c.iter().any(|x| x.ops.len() == 3 && matches!(x.ops[2], Op::Resize { new_offset, .. } if new_offset == MB)));
        assert!(c.iter().any(|x| x.ops.len() == 1), "free space on the right");
    }

    #[test]
    fn rules() {
        let mut d = disk(vec![part(1, MB, 10 * GB, "FAT32", GB)]);
        assert!(can_resize(&d, 0).is_ok(), "FAT32 can still move into free space");
        assert!(can_merge(&d, 0).is_err());
        assert_eq!(convert_targets(&d, &d.parts[0]).unwrap(), vec![Fs::Ntfs]);
        d.parts[0].kind = Kind::Efi;
        assert!(destructive(&d, &d.parts[0]).is_err());
        d.parts[0].kind = Kind::Data;
        d.parts[0].vol.as_mut().unwrap().windows = true;
        assert!(destructive(&d, &d.parts[0]).is_err());
        assert!(movable(&d.parts[0]).is_err());
    }

    #[test]
    fn widths_fit() {
        let w = widths(&[1, 1000, 5], 600.0, 4.0);
        assert!((w.iter().sum::<f32>() + 8.0 - 600.0).abs() < 0.5);
        assert!(w.iter().all(|x| *x >= 72.0 - 0.01));
    }
}

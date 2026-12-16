use crate::{app::App, highlight, shell::wide, theme::sp, widgets};
use eframe::egui::{self, Align2, Id, Key, Rect, Ui, pos2, vec2};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use windows::{Win32::Storage::FileSystem::ReplaceFileW, core::PCWSTR};

#[derive(Clone)]
pub struct Source {
    bytes: Vec<u8>,
    text: String,
    crlf: bool,
}

impl Source {
    pub fn decode(bytes: Vec<u8>) -> Option<Self> {
        let raw = if let Some(b) = bytes.strip_prefix(&[255, 254]) {
            if b.len() % 2 != 0 {
                return None;
            }
            String::from_utf16(
                &b.chunks_exact(2)
                    .map(|a| u16::from_le_bytes([a[0], a[1]]))
                    .collect::<Vec<_>>(),
            )
            .ok()?
        } else {
            std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .ok()?
                .to_owned()
        };
        let crlf = raw.contains("\r\n") || raw.is_empty();
        let text = raw.replace("\r\n", "\n");
        if text.contains(['\r', '\0'])
            || (crlf && raw.matches('\n').count() != raw.matches("\r\n").count())
        {
            return None;
        }
        Some(Self { bytes, text, crlf })
    }

    fn encode(&self, text: &str) -> Vec<u8> {
        let mut text = text.replace("\r\n", "\n");
        if self.crlf {
            text = text.replace('\n', "\r\n")
        }
        if self.bytes.starts_with(&[255, 254]) {
            let mut out = vec![255, 254];
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            out
        } else if self.bytes.starts_with(b"\xef\xbb\xbf") {
            [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat()
        } else {
            text.into_bytes()
        }
    }

    fn save(&self, path: &Path, text: &str) -> Result<(), String> {
        let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.permissions().readonly() {
            return Err("O arquivo não permite gravação direta.".into());
        }
        // Stage the complete contents beside the original before replacing it.
        let tmp = path.with_file_name(format!(
            ".nexfiles-{}-{}.tmp",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let mut f = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
        let result = (move || -> std::io::Result<()> {
            f.write_all(&self.encode(text))?;
            f.sync_all()?;
            drop(f);
            Ok(())
        })()
        .and_then(|_| {
            let mut current = Vec::new();
            fs::File::open(path)?
                .take(self.bytes.len() as u64 + 1)
                .read_to_end(&mut current)?;
            if current != self.bytes {
                return Err(std::io::Error::other(
                    "O arquivo mudou fora do editor. Copie suas alterações e reabra a prévia.",
                ));
            }
            unsafe {
                ReplaceFileW(
                    PCWSTR(wide(path).as_ptr()),
                    PCWSTR(wide(&tmp).as_ptr()),
                    PCWSTR::null(),
                    Default::default(),
                    None,
                    None,
                )
            }
            .map_err(std::io::Error::other)
        });
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result.map_err(|e| e.to_string())
    }
}

pub struct Editor {
    path: PathBuf,
    lang: &'static str,
    source: Source,
    text: String,
    focus: bool,
    discard: bool,
    cancel: bool,
    error: Option<String>,
    id: Id,
    layout: Option<(egui::FontId, bool, f32, std::sync::Arc<egui::Galley>)>,
}

impl Editor {
    pub fn new(path: PathBuf, lang: &'static str, source: Source) -> Self {
        Self {
            path,
            lang,
            text: source.text.clone(),
            source,
            focus: true,
            discard: false,
            cancel: false,
            error: None,
            layout: None,
            id: Id::unique(("edit-text", std::time::Instant::now())),
        }
    }

    pub fn request_cancel(&mut self) {
        self.cancel = true;
    }

    fn draw_text(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        pal: &crate::theme::Palette,
        ty: crate::theme::Type,
    ) {
        crate::preview::code_frame(ui, rect, pal);
        let inner = rect.shrink(sp::S1);
        let mut child = crate::app::child(ui, inner);
        child.set_clip_rect(inner.intersect(ui.clip_rect()));
        let font = ty.mono();
        let colors = highlight::Colors::new(pal.dark);
        let lang = self.lang;
        // The same scroll ID and gutter spacing keep the preview position on entry.
        egui::ScrollArea::both()
            .id_salt(("code", &self.path))
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                let count = self.text.bytes().filter(|&b| b == b'\n').count() + 1;
                let gw = ui
                    .painter()
                    .layout_no_wrap(count.to_string(), font.clone(), pal.text_3)
                    .size()
                    .x
                    + sp::S2;
                let mut edit_rect = ui.available_rect_before_wrap();
                edit_rect.min.x += gw;
                let mut input = crate::app::child(ui, edit_rect);
                let mut layout = |ui: &Ui, buf: &dyn egui::TextBuffer, _: f32| {
                    let scale = ui.ctx().pixels_per_point();
                    if let Some((old_font, dark, ppp, galley)) = &self.layout
                        && old_font == &font
                        && *dark == pal.dark
                        && *ppp == scale
                        && galley.text() == buf.as_str()
                    {
                        return galley.clone();
                    }
                    let mut job = highlight::highlight(buf.as_str(), lang, font.clone(), &colors);
                    if job.sections.is_empty() {
                        job = egui::text::LayoutJob::simple(
                            String::new(),
                            font.clone(),
                            pal.text,
                            f32::INFINITY,
                        );
                    }
                    job.keep_trailing_whitespace = true;
                    let galley = ui.painter().layout_job(job);
                    self.layout = Some((font.clone(), pal.dark, scale, galley.clone()));
                    galley
                };
                let out = egui::TextEdit::multiline(&mut self.text)
                    .id(self.id)
                    .font(font.clone())
                    .lock_focus(true)
                    .cursor_at_end(false)
                    .frame(egui::Frame::NONE)
                    .margin(0)
                    .align(Align2::LEFT_TOP)
                    .min_size(vec2((inner.width() - gw).max(24.), inner.height()))
                    .layouter(&mut layout)
                    .show(&mut input);
                if self.focus {
                    out.response.request_focus();
                    self.focus = false;
                }
                ui.expand_to_include_rect(out.response.rect);
                // Use the actual row positions, including the empty line after a final newline.
                for (idx, row) in out.galley.rows.iter().enumerate() {
                    let y = out.galley_pos.y + row.pos.y;
                    if y > ui.clip_rect().bottom() {
                        break;
                    }
                    if y + row.size.y < ui.clip_rect().top() {
                        continue;
                    }
                    ui.painter().text(
                        pos2(out.galley_pos.x - sp::S1, y),
                        Align2::RIGHT_TOP,
                        (idx + 1).to_string(),
                        font.clone(),
                        pal.text_3,
                    );
                }
            });
    }
}

impl App {
    pub fn show_editor(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(mut ed) = self.preview.editor.take() else {
            return;
        };
        let (pal, ty) = (&self.pal, self.ty);
        let ctx = ui.ctx();
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ed.request_cancel();
        }
        let focused = ctx.memory(|m| m.has_focus(ed.id));
        let mut save = focused && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, Key::S));
        if focused && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            ed.request_cancel();
        }
        let mut done = false;
        let bar = Rect::from_min_size(rect.min, vec2(rect.width(), sp::S4));
        let mut tools = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        tools.spacing_mut().item_spacing.x = sp::S1;
        if ed.discard {
            done = widgets::pill_button(&mut tools, pal, ty, "Descartar").clicked();
            if widgets::pill_button(&mut tools, pal, ty, "Voltar").clicked() {
                ed.discard = false;
                ed.focus = true;
            }
        } else {
            save |= widgets::pill_button(&mut tools, pal, ty, "Salvar")
                .on_hover_text("Ctrl+S")
                .clicked();
            ed.cancel |= widgets::pill_button(&mut tools, pal, ty, "Cancelar")
                .on_hover_text("Esc")
                .clicked();
        }
        let mut body = rect;
        body.min.y += sp::S5;
        body.max.y -= sp::S5;
        if let Some(msg) = if ed.discard {
            Some("Descartar alterações?")
        } else {
            ed.error.as_deref()
        } {
            let alert = Rect::from_min_size(body.min, vec2(body.width(), sp::S4));
            widgets::text_left(
                ui.painter(),
                alert.left_center(),
                msg,
                ty.small(),
                pal.danger,
                alert.width(),
            );
            ui.interact(alert, ed.id.with("error"), egui::Sense::hover())
                .on_hover_text(msg);
            body.min.y += sp::S5;
        }
        ed.draw_text(ui, body, pal, ty);
        let dirty = ed.text != ed.source.text;
        let name = crate::util::display_name(&ed.path);
        let label = if dirty { format!("• {name}") } else { name };
        let footer = Rect::from_min_size(pos2(rect.left(), rect.bottom() - sp::S4), bar.size());
        widgets::text_left(
            ui.painter(),
            footer.left_center(),
            &label,
            ty.body_strong(),
            if dirty { pal.accent } else { pal.text },
            footer.width(),
        );
        ui.interact(footer, ed.id.with("path"), egui::Sense::hover())
            .on_hover_text(ed.path.display().to_string());
        if save {
            if !dirty {
                done = true
            } else {
                match ed.source.save(&ed.path, &ed.text) {
                    Ok(()) => {
                        done = true;
                        if let Some(dir) = ed.path.parent() {
                            self.refresh_dir(dir);
                        }
                        self.toast("Arquivo salvo", false);
                    }
                    Err(e) => {
                        ed.error = Some(e);
                        ed.discard = false;
                    }
                }
            }
        } else if std::mem::take(&mut ed.cancel) {
            if dirty {
                ed.discard = true;
            } else {
                done = true;
            }
        }
        if done {
            ui.memory_mut(|m| m.surrender_focus(ed.id));
            self.preview.trim();
            ui.ctx().request_repaint();
        } else {
            self.preview.editor = Some(ed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_editor_renders_numbered_highlighted_lines_and_accepts_input() {
        let ctx = egui::Context::default();
        let pal = crate::theme::Palette::from_settings(&Default::default());
        let ty = crate::theme::Type { base: 14. };
        let source = Source::decode(b"[main]\nkey=42\n".to_vec()).unwrap();
        let mut ed = Editor::new("test.ini".into(), "ini", source);
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    ed.draw_text(
                        ui,
                        Rect::from_min_size(pos2(10., 10.), vec2(320., 240.)),
                        &pal,
                        ty,
                    );
                },
            )
        };
        frame(vec![]).textures_delta.clear();
        let mut out = frame(vec![egui::Event::Text(";".into())]);
        out.textures_delta.clear();
        assert_eq!(ed.text, ";[main]\nkey=42\n");
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        let code = texts.iter().find(|t| t.galley.text() == ed.text).unwrap();
        assert!(code.galley.job.sections.len() > 1);
        for (i, row) in code.galley.rows.iter().enumerate() {
            let number = texts
                .iter()
                .find(|t| t.galley.text() == (i + 1).to_string())
                .unwrap();
            assert!((number.pos.y - code.pos.y - row.pos.y).abs() < 1.);
        }
        assert_eq!(code.galley.rows.len(), 3);
    }

    #[test]
    fn preserves_encoding_and_tabs() {
        for bytes in [
            b"\xef\xbb\xbf\tkey=1\r\n".to_vec(),
            b"abc\n".to_vec(),
            vec![255, 254, 233, 0, 13, 0, 10, 0],
            vec![],
        ] {
            let s = Source::decode(bytes.clone()).unwrap();
            assert_eq!(s.encode(&s.text), bytes);
        }
        for b in [b"\xff".as_slice(), b"\xff\xfe\x00", b"a\0b", b"a\r\nb\n"] {
            assert!(Source::decode(b.to_vec()).is_none());
        }
    }
    #[test]
    fn saves_then_detects_conflict() {
        let path = std::env::temp_dir().join(format!(
            "nx-editor-{}-{}.ini",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let mut f = fs::File::create_new(&path).unwrap();
        f.write_all(b"a=1\r\n").unwrap();
        drop(f);
        let s = Source::decode(fs::read(&path).unwrap()).unwrap();
        s.save(&path, "a=2\n").unwrap();
        assert!(s.save(&path, "a=3\n").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"a=2\r\n");
        fs::remove_file(path).unwrap();
    }
}

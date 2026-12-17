use crate::theme::{Palette, Type};
use eframe::egui;
use egui::{Align2, Rect, Ui, pos2, vec2};
use std::path::Path;

pub struct Table {
    pub rows: Vec<csv::StringRecord>,
    pub columns: usize,
    pub partial: bool,
}

impl Table {
    pub fn parse(text: &str) -> Self {
        // Choose the separator with the most consistent multi-field records.
        let reader = |sep| {
            csv::ReaderBuilder::new()
                .has_headers(false)
                .flexible(true)
                .delimiter(sep)
                .from_reader(text.as_bytes())
        };
        let sep = [b'|', b'\t', b',', b';']
            .into_iter()
            .max_by_key(|&sep| {
                let mut counts = std::collections::HashMap::new();
                for row in reader(sep).records().take(12).flatten() {
                    if row.len() > 1 {
                        *counts.entry(row.len()).or_insert(0usize) += 1;
                    }
                }
                counts
                    .into_iter()
                    .map(|(width, n)| (n, width))
                    .max()
                    .unwrap_or_default()
            })
            .unwrap();
        let mut rows = Vec::new();
        let mut columns = 0;
        let mut partial = false;
        for record in reader(sep).records() {
            let Ok(row) = record else {
                partial = true;
                break;
            };
            if rows.len() >= 1500 {
                partial = true;
                break;
            }
            columns = columns.max(row.len());
            rows.push(row);
        }
        Self {
            rows,
            columns,
            partial,
        }
    }

    pub fn show(
        &self,
        ui: &mut Ui,
        rect: Rect,
        path: &Path,
        pal: &Palette,
        ty: Type,
        partial: bool,
    ) {
        if self.rows.is_empty() {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "CSV vazio",
                ty.small(),
                pal.text_3,
            );
            return;
        }
        let mut area = rect.shrink(4.);
        if partial {
            ui.painter().text(
                area.right_bottom(),
                Align2::RIGHT_BOTTOM,
                "Prévia parcial",
                ty.caption(),
                pal.text_2,
            );
            area.max.y -= 24.;
        }
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(area.intersect(ui.clip_rect()));
        child.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let width = 144.;
        let height = (ty.small().size + 12.).max(32.);
        egui::ScrollArea::both()
            .id_salt(("csv", path))
            .auto_shrink([false, false])
            .show_rows(&mut child, height, self.rows.len(), |ui, range| {
                for i in range {
                    let (row, _) = ui.allocate_exact_size(
                        vec2(width * self.columns as f32, height),
                        egui::Sense::hover(),
                    );
                    let clip = ui.clip_rect();
                    let first = ((clip.left() - row.left()) / width).floor() as usize;
                    let end = ((clip.right() - row.left()) / width).ceil() as usize;
                    if i == 0 || i % 2 == 0 {
                        ui.painter().rect_filled(
                            row,
                            0.,
                            if i == 0 {
                                pal.accent_soft
                            } else {
                                pal.input_bg
                            },
                        );
                    }
                    for j in first..end.min(self.columns) {
                        let cell = Rect::from_min_size(
                            row.min + vec2(width * j as f32, 0.),
                            vec2(width, height),
                        );
                        let value = self.rows[i].get(j).unwrap_or("");
                        let label = value
                            .chars()
                            .take(80)
                            .collect::<String>()
                            .replace(['\n', '\r'], " ");
                        let painter = ui.painter().with_clip_rect(cell.shrink(4.).intersect(clip));
                        painter.text(
                            pos2(cell.left() + 8., cell.center().y),
                            Align2::LEFT_CENTER,
                            label,
                            ty.small(),
                            if i == 0 { pal.accent } else { pal.text },
                        );
                        ui.painter()
                            .vline(cell.right(), cell.y_range(), (1., pal.separator));
                        ui.interact(cell, ui.scope_id().with((i, j)), egui::Sense::hover())
                            .on_hover_ui(|ui| {
                                ui.set_max_width(360.);
                                ui.label(value.chars().take(1024).collect::<String>());
                            });
                    }
                }
            });
    }
}

#[test]
fn quoted_and_ragged_records() {
    let t = Table::parse("nome;preço\n\"a;b\";1,25\n\"dois\nitens\";3,50\nfim");
    assert_eq!((t.rows.len(), t.columns), (4, 2));
    assert_eq!(&t.rows[2][0], "dois\nitens");
    assert_eq!(&Table::parse("x,y\n\"a,b\",2").rows[1][0], "a,b");
    assert!(Table::parse(&"a,b\n".repeat(1501)).partial);
}

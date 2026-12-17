//! Settings dialog.

use crate::app::App;
use crate::icons::{self, Icon};
use crate::settings::{Accent, Backdrop, Density, FontChoice, ThemeMode, ViewMode};
use crate::theme::{sp, Type};
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Id, Key, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

const TABS: [(Icon, &str); 6] = [
    (Icon::Palette, "Aparência"),
    (Icon::Text, "Tipografia"),
    (Icon::Grid, "Visualização"),
    (Icon::Eye, "Pré-visualização"),
    (Icon::Sliders, "Comportamento"),
    (Icon::InfoCircle, "Sobre"),
];

pub fn show(app: &mut App, ctx: &egui::Context) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let screen = ctx.content_rect();
    let size = vec2(752.0_f32.min(screen.width() - sp::S4), 560.0_f32.min(screen.height() - sp::S4));
    let modal = egui::Modal::new(Id::unique("settings"))
        .backdrop_color(Color32::from_black_alpha(if pal.dark { 120 } else { 70 }))
        .frame(egui::Frame::new().fill(pal.elevated).corner_radius(cr(sp::R_XL)).stroke(Stroke::new(1.0, pal.elevated_border)).inner_margin(0))
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let nav = Rect::from_min_size(rect.min, vec2(208.0, rect.height()));
            let body = Rect::from_min_max(pos2(nav.max.x, rect.min.y), rect.max);
            let nav_bg = if pal.dark { Color32::from_white_alpha(6) } else { Color32::from_black_alpha(6) };
            ui.painter().rect_filled(nav, egui::CornerRadius { nw: sp::R_XL, sw: sp::R_XL, ne: 0, se: 0 }, nav_bg);
            widgets::hairline(ui.painter(), nav.right_top(), nav.right_bottom(), pal.separator);

            // Nav
            let mut y = nav.min.y + sp::S2;
            ui.painter().text(pos2(nav.min.x + sp::S3, y + 12.0), Align2::LEFT_CENTER, "Configurações", ty.title(), pal.text);
            y += sp::S5;
            for (i, (icon, label)) in TABS.iter().enumerate() {
                let r = Rect::from_min_size(pos2(nav.min.x + sp::S1, y), vec2(nav.width() - sp::S2, sp::S4));
                let resp = ui.interact(r, Id::unique(("stab", i)), Sense::click());
                let on = app.settings_tab == i;
                let fill = if on { pal.selection_muted } else if resp.hovered() { pal.hover } else { Color32::TRANSPARENT };
                ui.painter().rect_filled(r, cr(sp::R_MD), fill);
                icons::paint(ui.painter(), *icon, Rect::from_min_size(pos2(r.min.x + sp::S1, r.center().y - 8.0), vec2(16.0, 16.0)), if on { pal.accent } else { pal.text_2 });
                ui.painter().text(pos2(r.min.x + sp::S4, r.center().y), Align2::LEFT_CENTER, *label, ty.body(), pal.text);
                if resp.clicked() {
                    app.settings_tab = i;
                }
                y += sp::S4 + sp::HALF;
            }

            // Close button
            let close = Rect::from_min_size(pos2(body.max.x - sp::S1 - sp::BUTTON, body.min.y + sp::S1), vec2(sp::BUTTON, sp::BUTTON));
            let mut cui = crate::app::child(ui, close);
            if widgets::icon_button(&mut cui, &pal, Icon::X, "Fechar (Esc)", false).clicked() {
                app.settings_open = false;
            }

            // Body
            let title_y = body.min.y + sp::S2 + 12.0;
            ui.painter().text(pos2(body.min.x + sp::S3, title_y), Align2::LEFT_CENTER, TABS[app.settings_tab].1, ty.title(), pal.text);
            let content = Rect::from_min_max(pos2(body.min.x + sp::S3, body.min.y + sp::S6 + sp::S1), pos2(body.max.x - sp::S3, body.max.y - sp::S2));
            let mut bui = crate::app::child(ui, content);
            bui.set_clip_rect(content.expand2(vec2(sp::S1, 0.0)));
            egui::ScrollArea::vertical().id_salt(("settings-body", app.settings_tab)).auto_shrink([false, false]).show(&mut bui, |ui| {
                ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
                ui.set_width(content.width() - sp::S1);
                match app.settings_tab {
                    0 => appearance(app, ui),
                    1 => typography(app, ui),
                    2 => view(app, ui),
                    3 => preview(app, ui),
                    4 => behaviour(app, ui),
                    _ => about(app, ui),
                }
            });
        });
    if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) && !ctx.egui_wants_keyboard_input() {
        app.settings_open = false;
    }
}

fn divider(app: &App, ui: &mut Ui) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    widgets::hairline(ui.painter(), r.left_center(), r.right_center(), app.pal.separator);
}

fn header(app: &App, ui: &mut Ui, text: &str) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::hover());
    ui.painter().text(pos2(r.min.x, r.max.y - sp::S1), Align2::LEFT_BOTTOM, text, app.ty.caption_strong(), app.pal.text_3);
}

fn appearance(app: &mut App, ui: &mut Ui) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Tema", "", |ui| {
        let cur = match s.theme {
            ThemeMode::Dark => 0,
            ThemeMode::Light => 1,
            ThemeMode::System => 2,
        };
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["Escuro", "Claro", "Sistema"], cur) {
            s.theme = [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System][i];
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Fundo da janela", "Sólido ou translúcido (Windows 11)", |ui| {
        let cur = match s.backdrop {
            Backdrop::Solid => 0,
            Backdrop::Mica => 1,
            Backdrop::MicaAlt => 2,
            Backdrop::Acrylic => 3,
        };
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["Sólido", "Mica", "Mica Alt", "Desfoque"], cur) {
            s.backdrop = [Backdrop::Solid, Backdrop::Mica, Backdrop::MicaAlt, Backdrop::Acrylic][i];
        }
    });
    if app.settings.backdrop.is_translucent() {
        divider(app, ui);
        let s = &mut app.settings;
        widgets::setting_row(ui, &pal, ty, "Opacidade das superfícies", "Quanto do fundo transparece", |ui| {
            let mut pct = (s.tint_opacity * 100.0).round();
            let r = ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(1.0).fixed_decimals(0).show_value(true).suffix("%"));
            if r.changed() {
                s.tint_opacity = pct / 100.0;
            }
        });
    }
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Cor de destaque", "", |ui| {
        ui.spacing_mut().item_spacing.x = sp::S1;
        for a in Accent::ALL.iter().rev() {
            let (r, resp) = ui.allocate_exact_size(vec2(sp::S3, sp::S3), Sense::click());
            let [cr_, cg, cb] = a.rgb();
            ui.painter().circle_filled(r.center(), 10.0, Color32::from_rgb(cr_, cg, cb));
            if s.accent == *a {
                ui.painter().circle_stroke(r.center(), 11.5, Stroke::new(2.0, pal.text));
            } else if resp.hovered() {
                ui.painter().circle_stroke(r.center(), 11.5, Stroke::new(1.0, pal.text_3));
            }
            if resp.on_hover_text(a.label()).clicked() {
                s.accent = *a;
            }
        }
    });
    divider(app, ui);
    // Scale applies when the slider is released (resizing the dialog under
    // the pointer mid-drag would make it jump).
    let scale_id = Id::unique("scale-drag");
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Escala da interface", "Também em Ctrl + = / Ctrl + − / Ctrl + 0", |ui| {
        let mut pct = ui.data(|d| d.get_temp::<f32>(scale_id)).unwrap_or((s.ui_scale * 100.0).round());
        let r = ui.add(egui::Slider::new(&mut pct, 50.0..=200.0).step_by(5.0).fixed_decimals(0).suffix("%"));
        if r.dragged() {
            ui.data_mut(|d| d.insert_temp(scale_id, pct));
        } else if r.drag_stopped() || r.changed() {
            s.ui_scale = pct / 100.0;
            ui.data_mut(|d| d.remove::<f32>(scale_id));
        }
        if (s.ui_scale - 1.0).abs() > 1e-3 && widgets::pill_button(ui, &pal, ty, "100%").clicked() {
            s.ui_scale = 1.0;
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Granulado (noise)", "Textura sutil sobre as superfícies", |ui| {
        let mut pct = (s.noise * 100.0).round();
        if ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(1.0).fixed_decimals(0).suffix("%")).changed() {
            s.noise = pct / 100.0;
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Dither", "Pontilhado que se dissolve do topo", |ui| {
        let mut pct = (s.dither * 100.0).round();
        if ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(1.0).fixed_decimals(0).suffix("%")).changed() {
            s.dither = pct / 100.0;
        }
    });
    if app.settings.dither > 0.0 {
        divider(app, ui);
        let s = &mut app.settings;
        widgets::setting_row(ui, &pal, ty, "Tamanho do ponto do dither", "", |ui| {
            let sizes = [1u8, 2, 3, 4];
            let cur = sizes.iter().position(|v| *v == s.dither_px).unwrap_or(1);
            if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["1 px", "2 px", "3 px", "4 px"], cur) {
                s.dither_px = sizes[i];
            }
        });
    }
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Degradê de cima para baixo", "Cor de destaque que some do topo", |ui| {
        let mut pct = (s.gradient * 100.0).round();
        if ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(1.0).fixed_decimals(0).suffix("%")).changed() {
            s.gradient = pct / 100.0;
        }
    });
    divider(app, ui);
    let pal2 = app.pal.clone();
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal2, ty, "Pastas na cor de destaque", "Os ícones de pasta acompanham a cor escolhida", |ui| {
        widgets::toggle(ui, &pal2, &mut s.folder_accent);
    });
    ui.add_space(sp::S2);
    // Mini preview of the surfaces.
    header(app, ui, "Prévia");
    ui.add_space(sp::S1);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 96.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, cr(sp::R_LG), pal.window_bg);
    crate::fx::paint(p, r, cr(sp::R_LG), &app.settings, &pal);
    p.rect_stroke(r, cr(sp::R_LG), Stroke::new(1.0, pal.separator), StrokeKind::Inside);
    let side = Rect::from_min_size(r.min + vec2(sp::S1, sp::S1), vec2(120.0, r.height() - sp::S2));
    for i in 0..3 {
        let rr = Rect::from_min_size(side.min + vec2(0.0, i as f32 * 28.0), vec2(side.width(), 24.0));
        if i == 0 {
            p.rect_filled(rr, cr(6), pal.selection_muted);
        }
        icons::paint(p, Icon::FolderFilled, Rect::from_min_size(rr.min + vec2(6.0, 6.0), vec2(12.0, 12.0)), pal.folder);
        p.rect_filled(Rect::from_min_size(rr.min + vec2(24.0, 9.0), vec2(56.0 - i as f32 * 8.0, 6.0)), cr(3), pal.text_3);
    }
    let main = Rect::from_min_max(pos2(side.max.x + sp::S1, r.min.y + sp::S1), r.max - vec2(sp::S1, sp::S1));
    p.rect_filled(main, cr(sp::R_MD), pal.content_bg);
    p.rect_stroke(main, cr(sp::R_MD), Stroke::new(1.0, pal.content_border), StrokeKind::Inside);
    let sel = Rect::from_min_size(main.min + vec2(sp::S1, sp::S1), vec2(main.width() * 0.45, 24.0));
    p.rect_filled(sel, cr(6), pal.accent);
    p.rect_filled(Rect::from_min_size(sel.min + vec2(8.0, 9.0), vec2(80.0, 6.0)), cr(3), Color32::from_white_alpha(200));
}

fn font_picker(app: &mut App, ui: &mut Ui, mono: bool) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    app.request_font_catalog();
    let filter_id = Id::unique(("font-filter", mono));
    let mut filter = ui.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_default();
    let w = ui.available_width();
    widgets::search_field(ui, &pal, ty, filter_id.with("edit"), &mut filter, "Filtrar fontes", "", w);
    ui.data_mut(|d| d.insert_temp(filter_id, filter.clone()));
    ui.add_space(sp::S1);
    let current = if mono { app.settings.mono_font.family.clone() } else { app.settings.ui_font.family.clone() };
    let (r, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
    ui.painter().rect_filled(r, cr(sp::R_MD), pal.input_bg);
    let mut lui = crate::app::child(ui, r.shrink(sp::HALF));
    lui.set_clip_rect(r.shrink(sp::HALF).intersect(ui.clip_rect()));
    let Some(cat) = app.font_catalog.clone() else {
        lui.painter().text(r.center(), Align2::CENTER_CENTER, "Carregando fontes do sistema…", ty.small(), pal.text_3);
        return;
    };
    let f = filter.to_lowercase();
    let hint = ["mono", "code", "consol", "courier", "cascadia"];
    let mut list: Vec<&crate::fonts::FamilyEntry> = cat.iter().filter(|e| f.is_empty() || e.lower.contains(&f)).collect();
    if mono && f.is_empty() {
        list.sort_by_key(|e| !hint.iter().any(|h| e.lower.contains(h)));
    }
    let mut chosen: Option<FontChoice> = None;
    let row_h = sp::S4 - sp::HALF;
    egui::ScrollArea::vertical().id_salt(("fonts", mono)).auto_shrink([false, false]).show_rows(&mut lui, row_h, list.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for e in &list[range] {
            let (rr, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
            let on = e.choice.family == current;
            if on {
                ui.painter().rect_filled(rr, cr(6), pal.accent_soft);
            } else if resp.hovered() {
                ui.painter().rect_filled(rr, cr(6), pal.hover);
            }
            widgets::text_left(ui.painter(), pos2(rr.min.x + sp::S1, rr.center().y), &e.choice.family, ty.body(), pal.text, rr.width() - sp::S4);
            if on {
                icons::paint(ui.painter(), Icon::Check, Rect::from_min_size(pos2(rr.max.x - sp::S3, rr.center().y - 8.0), vec2(16.0, 16.0)), pal.accent);
            }
            if resp.clicked() {
                chosen = Some(e.choice.clone());
            }
        }
    });
    if let Some(c) = chosen {
        if mono {
            app.settings.mono_font = c;
        } else {
            app.settings.ui_font = c;
        }
    }
}

fn typography(app: &mut App, ui: &mut Ui) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    header(app, ui, "Fonte da interface");
    ui.add_space(sp::S1);
    font_picker(app, ui, false);
    ui.add_space(sp::S2);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Tamanho do texto", "", |ui| {
        let sizes = [12.0, 13.0, 14.0, 15.0, 16.0];
        let cur = sizes.iter().position(|v| (*v - s.font_size).abs() < 0.1).unwrap_or(1);
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["12", "13", "14", "15", "16"], cur) {
            s.font_size = sizes[i];
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Restaurar padrão", "Segoe UI Variable / Cascadia Mono", |ui| {
        if widgets::pill_button(ui, &pal, ty, "Restaurar").clicked() {
            s.ui_font = crate::fonts::default_ui_font();
            s.mono_font = crate::fonts::default_mono_font();
        }
    });
    ui.add_space(sp::S2);
    header(app, ui, "Fonte do código (pré-visualização)");
    ui.add_space(sp::S1);
    font_picker(app, ui, true);
    ui.add_space(sp::S2);
    header(app, ui, "Amostra");
    ui.add_space(sp::S1);
    ui.label(egui::RichText::new("Arquivos, pastas e ideias — 0123456789").font(ty.title()).color(pal.text));
    ui.add_space(sp::HALF);
    ui.label(egui::RichText::new("fn main() { println!(\"NeXFiles\"); }").font(ty.mono()).color(pal.text_2));
    ui.add_space(sp::S2);
}

fn toggle_row(app: &mut App, ui: &mut Ui, label: &str, desc: &str, get: impl Fn(&mut crate::settings::Settings) -> &mut bool) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let v = get(&mut app.settings);
    widgets::setting_row(ui, &pal, ty, label, desc, |ui| {
        widgets::toggle(ui, &pal, v);
    });
    divider(app, ui);
}

fn view(app: &mut App, ui: &mut Ui) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Modo de visualização", "Também em Ctrl+1, Ctrl+2, Ctrl+3", |ui| {
        let cur = match s.view_mode {
            ViewMode::Columns => 0,
            ViewMode::List => 1,
            ViewMode::Grid => 2,
        };
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["Colunas", "Lista", "Grade"], cur) {
            s.view_mode = [ViewMode::Columns, ViewMode::List, ViewMode::Grid][i];
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Densidade das linhas", "", |ui| {
        let cur = if s.density == Density::Compact { 0 } else { 1 };
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["Compacta", "Confortável"], cur) {
            s.density = [Density::Compact, Density::Comfortable][i];
        }
    });
    divider(app, ui);
    let s = &mut app.settings;
    widgets::setting_row(ui, &pal, ty, "Tamanho na grade", "", |ui| {
        let sizes = [64.0, 96.0, 128.0];
        let cur = sizes.iter().position(|v| (*v - s.grid_size).abs() < 0.1).unwrap_or(1);
        if let Some(i) = widgets::segmented_text(ui, &pal, ty, &["Pequeno", "Médio", "Grande"], cur) {
            s.grid_size = sizes[i];
        }
    });
    divider(app, ui);
    toggle_row(app, ui, "Mostrar itens ocultos", "Ctrl+H", |s| &mut s.show_hidden);
    // Sub-option: only matters while hidden items are shown.
    {
        let (pal, ty) = (app.pal.clone(), app.ty);
        let on = app.settings.show_hidden;
        let v = &mut app.settings.hide_protected;
        ui.horizontal(|ui| {
            ui.add_space(sp::S3);
            ui.vertical(|ui| {
                ui.add_enabled_ui(on, |ui| {
                    widgets::setting_row(
                        ui,
                        &pal,
                        ty,
                        "Ocultar arquivos protegidos do sistema operacional (recomendado)",
                        "Desative para ver todos os itens ocultos, inclusive os do Windows",
                        |ui| {
                            widgets::toggle(ui, &pal, v);
                        },
                    );
                });
            });
        });
        divider(app, ui);
    }
    toggle_row(app, ui, "Mostrar extensões de arquivo", "", |s| &mut s.show_extensions);
    toggle_row(app, ui, "Pastas primeiro", "", |s| &mut s.folders_first);
    toggle_row(app, ui, "Barra lateral", "", |s| &mut s.show_sidebar);
}

fn preview(app: &mut App, ui: &mut Ui) {
    toggle_row(app, ui, "Painel de visualização", "Espaço alterna o painel", |s| &mut s.show_preview);
    toggle_row(app, ui, "Imagens", "Miniaturas e dimensões", |s| &mut s.preview_images);
    toggle_row(app, ui, "Vídeos", "Quadro do vídeo pelo Windows", |s| &mut s.preview_videos);
    toggle_row(app, ui, "Código e texto", "Com realce de sintaxe e números de linha", |s| &mut s.preview_code);
    toggle_row(app, ui, "Miniaturas", "Imagens em lista, colunas e grade. Outros formatos na grade", |s| &mut s.grid_thumbnails);
}

fn integration_row(ui: &mut Ui, pal: &crate::theme::Palette, ty: Type, label: &str, hint: &str, enabled: &mut bool) -> (Rect, bool) {
    let mut toggle = Rect::NOTHING;
    let mut test = false;
    widgets::setting_row(ui, pal, ty, label, hint, |ui| {
        toggle = widgets::toggle(ui, pal, enabled).rect;
        if *enabled {
            ui.add_space(sp::S1);
            test = widgets::pill_button(ui, pal, ty, "Testar")
                .on_hover_text("Testa a associação do Windows e verifica o programa iniciado. Não simula o teclado.").clicked();
        }
    });
    (toggle, test)
}

fn behaviour(app: &mut App, ui: &mut Ui) {
    use crate::integration::Action;
    let pal = app.pal.clone();
    for (action, label, hint) in [
        (Action::Folders, "Gerenciador de arquivos padrão", "Abrir pastas do sistema de arquivos com o NeXFiles"),
        (Action::Shortcut, "Abrir com Win + E", "Atalho direto com o app aberto. Fechado, depende do Windows."),
    ] {
        let before = action.enabled();
        let mut enabled = before;
        let (_, test) = integration_row(ui, &pal, app.ty, label, hint, &mut enabled);
        if test && before {
            match action.test() {
                Ok(()) => app.toast("O Windows iniciou o NeXFiles", false),
                Err(err) => app.toast(err, true),
            }
        }
        if enabled != before {
            if let Err(err) = action.apply(enabled) {
                app.toast(format!("Integração com o Windows: {err}"), true);
            } else {
                app.sync_win_e();
                app.toast(if enabled { "Associação registrada. Use Testar para conferir." } else { "Integração desativada" }, false);
            }
        }
        divider(app, ui);
    }
    toggle_row(app, ui, "Confirmar antes de mover para a Lixeira", "Exclusão permanente (Shift+Del) sempre confirma", |s| &mut s.confirm_delete);
    divider(app, ui);
    toggle_row(app, ui, "Reabrir abas ao iniciar", "Restaura as abas e painéis da última sessão", |s| &mut s.restore_tabs);
    let (pal, ty) = (app.pal.clone(), app.ty);

    ui.add_space(sp::S2);
    header(app, ui, "Busca indexada");
    toggle_row(app, ui, "Usar índice de busca", "Resultados instantâneos; o índice é atualizado em segundo plano", |s| &mut s.index_enabled);
    divider(app, ui);
    toggle_row(app, ui, "Indexar todas as unidades", "Desligado: apenas a pasta do usuário", |s| &mut s.index_all_drives);
    divider(app, ui);
    let st = app.index.status();
    let desc = if st.building {
        format!("Indexando… {} itens lidos", crate::util::group_digits(st.scanned))
    } else if let Some(b) = st.built {
        let age = b.elapsed().map(|d| d.as_secs()).unwrap_or(0);
        let when = if age < 60 { "agora".to_string() } else if age < 3600 { format!("há {} min", age / 60) } else { format!("há {} h", age / 3600) };
        format!("{} itens · atualizado {when}", crate::util::group_digits(st.count))
    } else {
        "Ainda não indexado".to_string()
    };
    let mut reindex = false;
    widgets::setting_row(ui, &pal, ty, "Índice", &desc, |ui| {
        let enabled = app.settings.index_enabled && !st.building;
        if ui.add_enabled_ui(enabled, |ui| widgets::button(ui, &pal, ty, "Reindexar", false, false)).inner.clicked() {
            reindex = true;
        }
    });
    if reindex {
        app.actions.push(crate::app::Action::Reindex);
    }
    if st.building {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
    }
    ui.add_space(sp::S2);
    header(app, ui, "Atalhos");
    let rows = [
        ("Buscar", "Ctrl+F"),
        ("Editar caminho", "Ctrl+L"),
        ("Voltar / Avançar", "Alt+← / Alt+→"),
        ("Pasta acima", "Backspace"),
        ("Renomear", "F2"),
        ("Nova pasta", "Ctrl+Shift+N"),
        ("Copiar / Recortar / Colar", "Ctrl+C / X / V"),
        ("Excluir permanentemente", "Shift+Del"),
        ("Atualizar", "F5"),
        ("Nova aba / Fechar aba", "Ctrl+T / Ctrl+W"),
        ("Reabrir aba fechada", "Ctrl+Shift+T"),
        ("Próxima / anterior aba", "Ctrl+Tab / Ctrl+Shift+Tab"),
        ("Painel duplo", "Ctrl+D"),
        ("Alternar painel", "Tab"),
        ("Copiar / mover para o outro painel", "Shift+F5 / Shift+F6"),
    ];
    for (k, v) in rows {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, sp::S4), Sense::hover());
        ui.painter().text(pos2(r.min.x, r.center().y), Align2::LEFT_CENTER, k, ty.body(), pal.text);
        ui.painter().text(pos2(r.max.x, r.center().y), Align2::RIGHT_CENTER, v, ty.small(), pal.text_2);
    }
}

fn about(app: &mut App, ui: &mut Ui) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    ui.add_space(sp::S2);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 88.0), Sense::hover());
    let ir = Rect::from_min_size(r.min, vec2(80.0, 80.0));
    ui.painter().image(icons::app_texture(ui.ctx()), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    ui.painter().text(pos2(ir.max.x + sp::S2, ir.min.y + 24.0), Align2::LEFT_CENTER, "NeXFiles", ty.heading(), pal.text);
    ui.painter().text(pos2(ir.max.x + sp::S2, ir.min.y + 56.0), Align2::LEFT_CENTER, format!("Versão {}", env!("CARGO_PKG_VERSION")), ty.small(), pal.text_2);
    ui.add_space(sp::S2);
    for line in [
        "Gerenciador de arquivos rápido e leve para Windows, escrito em Rust.",
        "Interface: egui · Ícones: Keyline Icons (keylineicons.com, licença MIT)",
        "Miniaturas e operações de arquivo usam o shell do Windows.",
    ] {
        ui.label(egui::RichText::new(line).font(ty.body()).color(pal.text_2));
        ui.add_space(sp::HALF);
    }
    updates(app, ui);
}

fn updates(app: &mut App, ui: &mut Ui) {
    use crate::update::State;
    ui.add_space(sp::S2);
    header(app, ui, "Atualizações");
    toggle_row(app, ui, "Atualizar automaticamente", "Procura novas versões no GitHub, baixa em segundo plano e instala ao reiniciar", |s| &mut s.auto_update);
    let (pal, ty) = (app.pal.clone(), app.ty);
    let state = app.updater.state();
    let desc = match &state {
        State::Idle => format!("Versão instalada: {}", crate::update::current_version()),
        State::Checking => "Procurando atualizações…".to_string(),
        State::UpToDate { at } => {
            let age = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
            let when = if age < 60 { "agora".to_string() } else if age < 3600 { format!("há {} min", age / 60) } else { format!("há {} h", age / 3600) };
            format!("Você está na versão mais recente ({}) · verificado {when}", crate::update::current_version())
        }
        State::Downloading { version } => match app.updater.progress() {
            Some(p) => format!("Baixando a versão {version}… {:.0}%", p * 100.0),
            None => format!("Baixando a versão {version}…"),
        },
        State::Ready { version, .. } => format!("Versão {version} baixada e pronta para instalar"),
        State::Failed(e) => format!("Não foi possível atualizar: {e}"),
    };
    if matches!(state, State::Checking | State::Downloading { .. }) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    let mut check = false;
    let mut restart = false;
    widgets::setting_row(ui, &pal, ty, "Versão", &desc, |ui| {
        if matches!(state, State::Ready { .. }) {
            if widgets::button(ui, &pal, ty, "Reiniciar e atualizar", true, false).clicked() {
                restart = true;
            }
        } else {
            let busy = matches!(state, State::Checking | State::Downloading { .. });
            if ui.add_enabled_ui(!busy, |ui| widgets::button(ui, &pal, ty, "Verificar agora", false, false)).inner.clicked() {
                check = true;
            }
        }
    });
    divider(app, ui);
    let how = if app.updater.is_installed() { "Instalado: as atualizações usam o instalador, em silêncio." } else { "Portátil: o próprio NeXFiles.exe é substituído pela nova versão." };
    widgets::setting_row(ui, &pal, ty, "Página de versões", how, |ui| {
        if widgets::pill_button(ui, &pal, ty, "Abrir no GitHub").clicked() {
            crate::shell::open_url(crate::update::RELEASES_PAGE);
        }
    });
    if check {
        let ctx = ui.ctx().clone();
        app.updater.check(&ctx);
    }
    if restart {
        let ctx = ui.ctx().clone();
        app.restart_to_update(&ctx);
    }
}

#[test]
fn integration_click_is_applied_once() {
    use egui::{Event, PointerButton, Modifiers};
    let ctx = egui::Context::default();
    let pal = crate::theme::Palette::from_settings(&Default::default());
    let ty = crate::theme::Type { base: 14. };
    let mut states = [false; 2];
    let mut clicks = Vec::new();
    let mut frame = |events| {
        let mut positions = [egui::Pos2::ZERO; 2];
        let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_width(420.);
                for i in 0..2 {
                    let before = states[i];
                    let mut enabled = before;
                    positions[i] = integration_row(ui, &pal, ty, "Windows", "Hint", &mut enabled).0.center();
                    if enabled != before {
                        clicks.push(i);
                        states[i] = enabled;
                    }
                }
            });
        });
        output.textures_delta.clear();
        positions
    };
    frame(vec![]);
    for pos in frame(vec![]) {
        frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE }]);
        }
        frame(vec![]);
    }
    assert_eq!(clicks, vec![0,1]);
    assert_eq!(states, [true,true]);
}

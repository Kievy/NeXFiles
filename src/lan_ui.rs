//! Local network transfer panel and approval prompts.

use crate::app::{Action, App, Location};
use crate::icons::{self, Icon};
use crate::lan::{Peer, Status};
use crate::theme::{Palette, Type, sp};
use crate::util;
use crate::widgets::{self, cr};
use eframe::egui::{self, Align2, Color32, Id, Key, Modifiers, Rect, Sense, Stroke, Ui, pos2, vec2};

const W: f32 = 640.0;
const QR: f32 = 168.0;

fn frame(pal: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(pal.elevated)
        .corner_radius(cr(sp::R_XL))
        .inner_margin(sp::S3 as i8)
        .stroke(Stroke::new(1.0, pal.elevated_border))
}

fn label(ui: &mut Ui, text: impl Into<String>, font: egui::FontId, color: Color32) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text.into()).font(font).color(color)).truncate())
}

/// Thin progress bar filling the available width.
fn progress(ui: &mut Ui, pal: &Palette, frac: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(r, cr(2), pal.track);
    let w = (r.width() * frac.clamp(0.0, 1.0)).max(2.0);
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(w, r.height())), cr(2), pal.accent);
}

/// A list row: icon, title + detail, and controls on the right.
fn row(ui: &mut Ui, pal: &Palette, ty: Type, icon: Icon, title: &str, detail: &str, right: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, sp::S5), Sense::hover());
    let ir = Rect::from_min_size(pos2(rect.min.x, rect.center().y - 8.0), vec2(sp::ICON, sp::ICON));
    icons::paint(ui.painter(), icon, ir, pal.text_2);
    let ctrl = Rect::from_min_max(pos2(rect.min.x + w * 0.45, rect.min.y), rect.max);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(ctrl).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = sp::S1;
    right(&mut c);
    let tx = ir.max.x + sp::S1 + sp::HALF;
    let tw = (c.min_rect().min.x - tx - sp::S2).max(sp::S6);
    if detail.is_empty() {
        widgets::text_left(ui.painter(), pos2(tx, rect.center().y), title, ty.body(), pal.text, tw);
    } else {
        widgets::text_left(ui.painter(), pos2(tx, rect.center().y - 8.0), title, ty.body(), pal.text, tw);
        widgets::text_left(ui.painter(), pos2(tx, rect.center().y + 9.0), detail, ty.caption(), pal.text_3, tw);
    }
}

fn paint_qr(ui: &mut Ui, pal: &Palette, rect: Rect, width: usize, mods: &[bool]) {
    let p = ui.painter();
    p.rect_filled(rect, cr(sp::R_LG), Color32::WHITE);
    let quiet = 2.0;
    let m = rect.width() / (width as f32 + quiet * 2.0);
    let origin = rect.min + vec2(m * quiet, m * quiet);
    for y in 0..width {
        for x in 0..width {
            if mods[y * width + x] {
                let r = Rect::from_min_size(origin + vec2(x as f32 * m, y as f32 * m), vec2(m, m));
                // Slight overlap avoids hairline seams between modules.
                p.rect_filled(r.expand(0.25), 0, Color32::BLACK);
            }
        }
    }
    let _ = pal;
}

/// Rounded, softly filled block that groups one part of the panel.
fn block(pal: &Palette) -> egui::Frame {
    egui::Frame::new().fill(pal.input_bg).corner_radius(cr(sp::R_LG)).inner_margin(sp::S2 as i8)
}

/// Section heading with optional controls on the right.
fn heading(ui: &mut Ui, pal: &Palette, ty: Type, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.add_space(sp::S3);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, sp::S3), Sense::hover());
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = sp::S1;
    right(&mut c);
    widgets::text_left(ui.painter(), rect.left_center(), title, ty.body_strong(), pal.text, c.min_rect().min.x - rect.min.x - sp::S2);
    ui.add_space(sp::S1);
}

/// "① text" step line.
fn step(ui: &mut Ui, pal: &Palette, ty: Type, n: u32, text: &str) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    let c = pos2(rect.min.x + 10.0, rect.center().y);
    ui.painter().circle_filled(c, 10.0, pal.accent.gamma_multiply(0.18));
    ui.painter().text(c, Align2::CENTER_CENTER, n.to_string(), ty.caption_strong(), pal.accent);
    widgets::text_left(ui.painter(), pos2(rect.min.x + 28.0, rect.center().y), text, ty.body(), pal.text_2, w - 28.0);
}

pub fn panel(app: &mut App, ctx: &egui::Context) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    let mut close = false;
    let mut acts: Vec<Action> = Vec::new();
    let screen = ctx.content_rect();
    let max_h = (screen.height() - sp::S6 * 2.0).max(320.0);

    let modal = egui::Modal::new(Id::unique("lan-panel"))
        .backdrop_color(Color32::from_black_alpha(if pal.dark { 120 } else { 70 }))
        .frame(frame(&pal))
        .show(ctx, |ui| {
            let w = W.min(screen.width() - sp::S6 * 2.0);
            ui.set_width(w);
            ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);

            // Header: what this is, and how this PC shows up.
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::S5, sp::S5), Sense::hover());
                ui.painter().rect_filled(r, cr(sp::R_MD), pal.accent.gamma_multiply(0.18));
                icons::paint_centered(ui.painter(), Icon::Airdrop, r, sp::ICON + 4.0, pal.accent);
                ui.add_space(sp::HALF);
                ui.vertical(|ui| {
                    label(ui, "Transferência local", ty.title(), pal.text);
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let (d, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(d.center(), 3.5, Color32::from_rgb(52, 199, 123));
                        label(ui, format!("Visível na rede como “{}” · sem internet", app.lan.name), ty.caption(), pal.text_3);
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if widgets::icon_button(ui, &pal, Icon::X, "Fechar (Esc)", false).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(sp::S2);

            if let Some(e) = app.lan.error.clone() {
                label(ui, e, ty.body(), pal.danger);
                ui.add_space(sp::S1);
                if widgets::button(ui, &pal, ty, "Tentar novamente", true, false).clicked() {
                    app.lan.start();
                }
                return;
            }

            egui::ScrollArea::vertical().max_height(max_h - 150.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
                // Room for the scroll bar so it never sits on the blocks.
                ui.set_max_width(ui.available_width() - sp::S2);
                connect_block(app, ui, &pal, ty, &mut acts);
                share_block(app, ui, &pal, ty);
                peers_block(app, ui, &pal, ty);
                activity_block(app, ui, &pal, ty, &mut acts);
                dest_block(app, ui, &pal, ty);
            });

            // Footer
            ui.add_space(sp::S2);
            widgets::hairline(ui.painter(), pos2(ui.max_rect().min.x, ui.cursor().min.y), pos2(ui.max_rect().max.x, ui.cursor().min.y), pal.separator);
            ui.add_space(sp::S2);
            ui.horizontal(|ui| {
                widgets::toggle(ui, &pal, &mut app.settings.lan_autostart);
                label(ui, "Ficar visível ao abrir o NeXFiles", ty.body(), pal.text_2);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button(ui, &pal, ty, "Fechar", true, false).clicked() {
                        close = true;
                    }
                    if widgets::button(ui, &pal, ty, "Ficar invisível", false, false).on_hover_text("Sai da rede: ninguém mais encontra este PC").clicked() {
                        app.lan.stop();
                        close = true;
                    }
                });
            });
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                close = true;
            }
        });
    if modal.should_close() {
        close = true;
    }
    if close {
        app.lan_open = false;
    }
    app.actions.extend(acts);
}

fn connect_block(app: &mut App, ui: &mut Ui, pal: &Palette, ty: Type, acts: &mut Vec<Action>) {
    let urls = app.lan.urls().to_vec();
    if app.lan_url >= urls.len() {
        app.lan_url = 0;
    }
    let Some((url, adapter)) = urls.get(app.lan_url).cloned() else {
        block(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            row(ui, pal, ty, Icon::Wifi, "Sem conexão de rede", "Conecte-se a um Wi-Fi ou cabo para transferir.", |_| {});
        });
        return;
    };
    block(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let (qr_rect, _) = ui.allocate_exact_size(vec2(QR, QR), Sense::hover());
            if let Some((w, mods)) = app.lan.qr(&url) {
                let mods = mods.to_vec();
                paint_qr(ui, pal, qr_rect, w, &mods);
            }
            ui.add_space(sp::S2);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
                ui.add_space(sp::HALF);
                label(ui, "Conectar o celular", ty.body_strong(), pal.text);
                ui.add_space(sp::S1);
                step(ui, pal, ty, 1, "Aponte a câmera do celular para o código");
                step(ui, pal, ty, 2, "Na página, escolha Enviar ao PC ou Baixar do PC");
                step(ui, pal, ty, 3, "Confirme o pedido que aparece aqui");
                ui.add_space(sp::S2);
                // Address, for typing it in by hand.
                let font = egui::FontId::new(ty.base + 1.0, ty.mono().family);
                let tw = ui.painter().layout_no_wrap(url.clone(), font.clone(), pal.text).size().x;
                let (r, resp) = ui.allocate_exact_size(vec2(tw + sp::S2 * 2.0 + sp::ICON + sp::S1, sp::S4), Sense::click());
                ui.painter().rect_filled(r, cr(sp::R_MD), if resp.hovered() { pal.hover } else { pal.elevated });
                ui.painter().rect_stroke(r, cr(sp::R_MD), Stroke::new(1.0, pal.separator), egui::StrokeKind::Inside);
                ui.painter().text(pos2(r.min.x + sp::S2, r.center().y), Align2::LEFT_CENTER, &url, font, pal.accent);
                let ir = Rect::from_min_size(pos2(r.max.x - sp::S2 - sp::ICON, r.center().y - sp::ICON / 2.0), vec2(sp::ICON, sp::ICON));
                icons::paint(ui.painter(), Icon::Copy, ir, pal.text_3);
                if resp.on_hover_text("Ou digite este endereço no navegador · clique para copiar").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    ui.ctx().copy_text(url.clone());
                    acts.push(Action::Toast("Endereço copiado".into()));
                }
                ui.add_space(sp::HALF);
                ui.horizontal(|ui| {
                    label(ui, format!("Rede: {adapter}"), ty.caption(), pal.text_3);
                    if urls.len() > 1 {
                        let r = ui.add(egui::Label::new(egui::RichText::new("Trocar rede").font(ty.caption()).color(pal.accent)).sense(Sense::click()));
                        if r.on_hover_text("Use se o celular não abrir a página").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            app.lan_url = (app.lan_url + 1) % urls.len();
                        }
                    }
                });
            });
        });
    });
}

fn share_block(app: &mut App, ui: &mut Ui, pal: &Palette, ty: Type) {
    let shared = app.lan.state.lock().unwrap().shared.clone();
    let total: u64 = shared.iter().map(|f| f.size).sum();
    let sel = app.p.sel.set.len();
    let title = if shared.is_empty() {
        "Compartilhar".to_string()
    } else {
        format!("Compartilhar · {} · {}", util::format_count(shared.len(), "arquivo", "arquivos"), util::format_size(total))
    };
    let mut add = false;
    let mut clear = false;
    heading(ui, pal, ty, &title, |ui| {
        if !shared.is_empty() && widgets::pill_button(ui, pal, ty, "Limpar").clicked() {
            clear = true;
        }
        let r = ui.add_enabled_ui(sel > 0, |ui| widgets::pill_button(ui, pal, ty, &if sel > 0 { format!("+ Adicionar seleção ({sel})") } else { "+ Adicionar seleção".into() })).inner;
        if r.on_disabled_hover_text("Selecione arquivos ou pastas no explorador primeiro").clicked() {
            add = true;
        }
    });
    if add {
        let paths = app.selected_paths();
        app.lan.add_shared(&paths);
    }
    if clear {
        app.lan.set_shared(&[]);
    }
    if shared.is_empty() {
        block(pal).show(ui, |ui| {
            ui.set_width(ui.available_width());
            row(
                ui,
                pal,
                ty,
                Icon::Send,
                "Nenhum arquivo compartilhado",
                "Selecione arquivos no explorador e clique em Adicionar seleção.",
                |_| {},
            );
            ui.add_space(sp::HALF);
            label(ui, "O celular baixa pela página do QR code; outros PCs recebem pelo botão Enviar.", ty.caption(), pal.text_3);
        });
        return;
    }
    let mut remove = None;
    block(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (i, f) in shared.iter().enumerate().take(5) {
            let (dir, base) = match f.name.rsplit_once('/') {
                Some((d, b)) => (d.replace('/', " › "), b.to_string()),
                None => (String::new(), f.name.clone()),
            };
            let detail = if dir.is_empty() { util::format_size(f.size) } else { format!("{dir} · {}", util::format_size(f.size)) };
            row(ui, pal, ty, Icon::Document, &base, &detail, |ui| {
                if widgets::icon_button(ui, pal, Icon::X, "Tirar da lista", false).clicked() {
                    remove = Some(i);
                }
            });
        }
        if shared.len() > 5 {
            label(ui, format!("e mais {}", util::format_count(shared.len() - 5, "arquivo", "arquivos")), ty.caption(), pal.text_3);
        }
    });
    if let Some(i) = remove {
        app.lan.remove_shared(i);
    }
}

fn peers_block(app: &mut App, ui: &mut Ui, pal: &Palette, ty: Type) {
    heading(ui, pal, ty, "PCs na rede", |_| {});
    let (mut peers, can_send): (Vec<Peer>, bool) = {
        let st = app.lan.state.lock().unwrap();
        (st.peers.values().cloned().collect(), !st.shared.is_empty())
    };
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    block(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if peers.is_empty() {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::ICON, sp::S5), Sense::hover());
                // Gentle pulse: we are looking.
                let t = ui.input(|i| i.time) as f32;
                let a = 0.45 + 0.35 * (t * 2.4).sin();
                icons::paint(ui.painter(), Icon::Wifi, Rect::from_center_size(r.center(), vec2(sp::ICON, sp::ICON)), pal.text_3.gamma_multiply(a));
                ui.add_space(sp::HALF);
                ui.vertical(|ui| {
                    ui.add_space(sp::HALF);
                    label(ui, "Procurando PCs com o NeXFiles aberto…", ty.body(), pal.text_2);
                    label(ui, "Não aparece? Abra a Transferência local no outro PC e permita o NeXFiles em redes privadas.", ty.caption(), pal.text_3);
                });
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        for p in peers {
            let ip = p.addr.ip().to_string();
            row(ui, pal, ty, Icon::Monitor, &p.name, &ip, |ui| {
                let r = ui.add_enabled_ui(can_send, |ui| widgets::button(ui, pal, ty, "Enviar", true, false)).inner;
                let r = if can_send { r.on_hover_text("Enviar os arquivos compartilhados") } else { r.on_disabled_hover_text("Adicione arquivos em Compartilhar") };
                if r.clicked() {
                    app.lan.send_to(&p);
                }
            });
        }
    });
}

/// Where received files go.
fn dest_block(app: &mut App, ui: &mut Ui, pal: &Palette, ty: Type) {
    heading(ui, pal, ty, "Arquivos recebidos", |_| {});
    let dest = app.lan_dest();
    let mut pick = false;
    block(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        row(ui, pal, ty, Icon::Folder, &format!("Salvar em {}", util::display_name(&dest)), &dest.display().to_string(), |ui| {
            if widgets::pill_button(ui, pal, ty, "Alterar…").clicked() {
                pick = true;
            }
            if app.settings.lan_dest.is_some() && widgets::pill_button(ui, pal, ty, "Downloads").on_hover_text("Voltar para a pasta Downloads").clicked() {
                app.settings.lan_dest = None;
            }
        });
    });
    if pick {
        // The picker is a dialog of its own; the panel comes back after it.
        app.lan_open = false;
        app.pick_folder_for("Salvar arquivos recebidos em", "Usar esta pasta", dest, crate::picker::PickFor::LanDest);
    }
}

fn activity_block(app: &mut App, ui: &mut Ui, pal: &Palette, ty: Type, acts: &mut Vec<Action>) {
    let (incoming, outgoing, access) = {
        let st = app.lan.state.lock().unwrap();
        (
            st.incoming.iter().filter(|r| r.status != Status::Pending).cloned().collect::<Vec<_>>(),
            st.outgoing.clone(),
            st.access.iter().filter(|r| r.status != Status::Pending).cloned().collect::<Vec<_>>(),
        )
    };
    if incoming.is_empty() && outgoing.is_empty() && access.is_empty() {
        return;
    }
    let finished = incoming.iter().any(|r| !r.status.is_open()) || outgoing.iter().any(|r| !r.status.is_open()) || access.iter().any(|r| !r.status.is_open());
    let mut clear = false;
    heading(ui, pal, ty, "Atividade", |ui| {
        if finished && widgets::pill_button(ui, pal, ty, "Limpar concluídos").clicked() {
            clear = true;
        }
    });
    if clear {
        app.lan.clear_finished();
    }
    for r in incoming.iter().rev() {
        let (total, got) = (r.total(), r.received());
        let n = util::format_count(r.files.len(), "arquivo", "arquivos");
        let (title, detail) = match &r.status {
            Status::Accepted => (format!("Recebendo de {}", r.from), format!("{n} · aguardando início")),
            Status::Transferring => (format!("Recebendo de {}", r.from), format!("{} de {}", util::format_size(got), util::format_size(total))),
            Status::Done => (format!("Recebido de {}", r.from), format!("{n} · {}", util::format_size(total))),
            Status::Rejected => (format!("Recusado: {}", r.from), n),
            Status::Failed(e) => (format!("Falhou: {}", r.from), e.clone()),
            _ => (format!("Expirou: {}", r.from), n),
        };
        let dest = r.dest.clone();
        let done = r.status == Status::Done;
        let only = (r.saved.len() == 1).then(|| r.saved[0].clone());
        row(ui, pal, ty, Icon::Import, &title, &detail, |ui| {
            if done && widgets::pill_button(ui, pal, ty, "Mostrar").clicked() {
                match &only {
                    Some(p) => acts.push(Action::Focus { dir: dest.clone(), item: Some(p.clone()) }),
                    None => acts.push(Action::Navigate(Location::Dir(dest.clone()))),
                }
            }
        });
        if r.status == Status::Transferring {
            progress(ui, pal, if total == 0 { 1.0 } else { got as f32 / total as f32 });
            ui.add_space(sp::S1);
        }
    }
    for o in outgoing.iter().rev() {
        let n = util::format_count(o.files, "arquivo", "arquivos");
        let (title, detail) = match &o.status {
            Status::Pending => (format!("Enviando para {}", o.to), format!("Aguardando {} aceitar…", o.to)),
            Status::Transferring | Status::Accepted => (format!("Enviando para {}", o.to), format!("{} de {}", util::format_size(o.sent), util::format_size(o.total))),
            Status::Done => (format!("Enviado para {}", o.to), format!("{n} · {}", util::format_size(o.total))),
            Status::Rejected => (format!("{} recusou", o.to), n),
            Status::Failed(e) => (format!("Falha ao enviar para {}", o.to), e.clone()),
            Status::Expired => (format!("Cancelado: {}", o.to), n),
        };
        let open = o.status.is_open();
        let id = o.id;
        row(ui, pal, ty, Icon::Send, &title, &detail, |ui| {
            if open && widgets::pill_button(ui, pal, ty, "Cancelar").clicked() {
                if let Some(x) = app.lan.state.lock().unwrap().outgoing.iter_mut().find(|x| x.id == id) {
                    x.status = Status::Expired;
                }
            }
        });
        if o.status == Status::Transferring {
            progress(ui, pal, if o.total == 0 { 1.0 } else { o.sent as f32 / o.total as f32 });
            ui.add_space(sp::S1);
        }
    }
    for a in access.iter().rev() {
        let (title, detail) = match a.status {
            Status::Accepted => (format!("{} pode baixar seus arquivos", a.from), format!("{} · {}", a.ip, util::format_count(a.downloads, "download", "downloads"))),
            Status::Rejected => (format!("Acesso recusado: {}", a.from), a.ip.to_string()),
            _ => (format!("Acesso encerrado: {}", a.from), a.ip.to_string()),
        };
        let (open, id) = (a.status == Status::Accepted, a.id);
        row(ui, pal, ty, if a.mobile { Icon::Mobile } else { Icon::Monitor }, &title, &detail, |ui| {
            if open && widgets::pill_button(ui, pal, ty, "Revogar").clicked() {
                app.lan.revoke_access(id);
            }
        });
    }
}

/// Approval prompt for the oldest pending request (shown even with the
/// panel closed, so a phone waiting on "Aguardando…" gets an answer).
pub fn approvals(app: &mut App, ctx: &egui::Context) {
    let (pal, ty) = (app.pal.clone(), app.ty);
    enum Req {
        In(crate::lan::Incoming),
        Acc(crate::lan::Access, usize, u64),
    }
    let req = {
        let st = app.lan.state.lock().unwrap();
        let inc = st.incoming.iter().filter(|r| r.status == Status::Pending).min_by_key(|r| r.id).cloned();
        let acc = st.access.iter().filter(|r| r.status == Status::Pending).min_by_key(|r| r.id).cloned();
        match (inc, acc) {
            (Some(i), Some(a)) if a.id < i.id => Some(Req::Acc(a, st.shared.len(), st.shared.iter().map(|f| f.size).sum())),
            (Some(i), _) => Some(Req::In(i)),
            (None, Some(a)) => Some(Req::Acc(a, st.shared.len(), st.shared.iter().map(|f| f.size).sum())),
            (None, None) => None,
        }
    };
    let Some(req) = req else { return };
    let dest = app.lan_dest();
    let mut answer: Option<bool> = None;
    let key = match &req {
        Req::In(r) => ("in", r.id),
        Req::Acc(a, _, _) => ("acc", a.id),
    };
    egui::Modal::new(Id::unique(("lan-approve", key)))
        .backdrop_color(Color32::from_black_alpha(if pal.dark { 120 } else { 70 }))
        .frame(frame(&pal))
        .show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing = vec2(sp::S1, 0.0);
            let (from, ip, phone) = match &req {
                Req::In(r) => (r.from.clone(), r.ip, r.mobile),
                Req::Acc(a, _, _) => (a.from.clone(), a.ip, a.mobile),
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(sp::S5, sp::S5), Sense::hover());
                ui.painter().circle_filled(r.center(), sp::S5 / 2.0, pal.accent.gamma_multiply(0.18));
                icons::paint_centered(ui.painter(), if phone { Icon::Mobile } else { Icon::Monitor }, r, sp::ICON + 4.0, pal.accent);
                ui.add_space(sp::HALF);
                ui.vertical(|ui| {
                    let title = match &req {
                        Req::In(r) => format!("{from} quer enviar {}", util::format_count(r.files.len(), "arquivo", "arquivos")),
                        Req::Acc(..) => format!("{from} quer baixar seus arquivos"),
                    };
                    ui.add(egui::Label::new(egui::RichText::new(title).font(ty.title()).color(pal.text)).wrap());
                    ui.add_space(2.0);
                    let sub = match &req {
                        Req::In(r) => format!("{ip} · {}", util::format_size(r.total())),
                        Req::Acc(..) => ip.to_string(),
                    };
                    label(ui, sub, ty.caption(), pal.text_3);
                });
            });
            ui.add_space(sp::S2);
            match &req {
                Req::In(r) => {
                    egui::Frame::new().fill(pal.input_bg).corner_radius(cr(sp::R_MD)).inner_margin(egui::Margin::symmetric(sp::S2 as i8, sp::S1 as i8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for f in r.files.iter().take(6) {
                            ui.horizontal(|ui| {
                                let (rr, _) = ui.allocate_exact_size(vec2(ui.available_width(), sp::S3), Sense::hover());
                                let sz = widgets::text_right(ui.painter(), pos2(rr.max.x, rr.center().y), &util::format_size(f.size), ty.caption(), pal.text_3);
                                widgets::text_left(ui.painter(), pos2(rr.min.x, rr.center().y), &f.name, ty.body(), pal.text, sz.min.x - rr.min.x - sp::S2);
                            });
                        }
                        if r.files.len() > 6 {
                            label(ui, format!("e mais {}", util::format_count(r.files.len() - 6, "arquivo", "arquivos")), ty.caption(), pal.text_3);
                        }
                    });
                    ui.add_space(sp::S1);
                    label(ui, format!("Serão salvos em {}", dest.display()), ty.caption(), pal.text_3);
                }
                Req::Acc(_, n, size) => {
                    let body = format!(
                        "Vai poder baixar {} da lista Compartilhar ({}). Você pode revogar o acesso depois, em Atividade.",
                        if *n == 1 { "o arquivo".to_string() } else { format!("os {n} arquivos") },
                        util::format_size(*size)
                    );
                    ui.add(egui::Label::new(egui::RichText::new(body).font(ty.body()).color(pal.text_2)).wrap());
                }
            }
            ui.add_space(sp::S3);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ok = if matches!(req, Req::In(_)) { "Aceitar" } else { "Permitir" };
                if widgets::button(ui, &pal, ty, ok, true, false).clicked() {
                    answer = Some(true);
                }
                if widgets::button(ui, &pal, ty, "Recusar", false, false).clicked() {
                    answer = Some(false);
                }
            });
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                answer = Some(false);
            }
        });
    if let Some(ok) = answer {
        match req {
            Req::In(r) => app.lan.answer_incoming(r.id, ok),
            Req::Acc(a, _, _) => app.lan.answer_access(a.id, ok),
        }
    }
    let _ = Align2::CENTER_CENTER;
}

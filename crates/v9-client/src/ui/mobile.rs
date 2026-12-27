use super::style::BoldText;
use crate::account::{self, Session};
use eframe::egui;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
#[derive(Default)]
pub(super) struct Pairing {
    pub visible: bool,
    rx: Option<mpsc::Receiver<Event>>,
    commands: Option<mpsc::Sender<()>>,
    code: Option<qrcode::QrCode>,
    digits: String,
    approved: bool,
    error: String,
    started: Option<Instant>,
    device: String,
}
enum Event {
    Qr(qrcode::QrCode),
    Scanned(String),
    Approved,
    Ended,
    Error(String),
}
impl Pairing {
    pub fn start(&mut self, session: Option<Session>) {
        *self = Self {
            visible: true,
            ..Default::default()
        };
        let Some(s) = session else {
            self.error = "请先登录桌面账号".into();
            return;
        };
        self.device = s.device.clone();
        let (tx, rx) = mpsc::channel();
        let (commands, input) = mpsc::channel();
        self.rx = Some(rx);
        self.commands = Some(commands);
        let start = Instant::now();
        self.started = Some(start);
        std::thread::spawn(move || {
            let emit = |event| {
                let _ = tx.send(event);
                (s.repaint)();
            };
            let call = |path, body: Option<&serde_json::Value>| {
                let r = account::request(&s.base, "POST", path, Some(&s.token), body)?;
                if r.status == 404 {
                    return Err(
                        "当前平台未提供手机配对服务（404），请检查平台地址或更新服务端。".into(),
                    );
                }
                if r.status != 200 {
                    return Err(account::api_error(&r));
                }
                Ok(r.body)
            };
            let issue = call("/api/mobile/pair", None);
            let ticket = match issue {
                Ok(v) => v["ticket"].as_str().unwrap_or_default().to_string(),
                Err(e) => {
                    emit(Event::Error(e));
                    return;
                }
            };
            if !ticket.starts_with("v9pair_") {
                emit(Event::Error("无效的配对响应".into()));
                return;
            }
            let decision = |action: &str| {
                call(
                    "/api/mobile/decision",
                    Some(&serde_json::json!({"ticket":ticket,"action":action})),
                )
            };
            let Ok(q) = qrcode::QrCode::new(&ticket) else {
                emit(Event::Error("生成二维码失败".into()));
                return;
            };
            emit(Event::Qr(q));
            while start.elapsed() < Duration::from_secs(90) {
                let action = match input.recv_timeout(Duration::from_millis(1200)) {
                    Ok(()) => "approve",
                    Err(mpsc::RecvTimeoutError::Timeout) => "status",
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                match decision(action) {
                    Ok(v) if v["ended"] == true => {
                        emit(Event::Ended);
                        return;
                    }
                    Ok(v) if v["approved"] == true => emit(Event::Approved),
                    Ok(v) => {
                        if let Some(code) = v["code"].as_str() {
                            emit(Event::Scanned(code.into()))
                        }
                    }
                    Err(e) => {
                        emit(Event::Error(e));
                        break;
                    }
                }
            }
            let _ = decision("cancel");
        });
    }
    pub fn show(&mut self, ctx: &egui::Context, session: Option<Session>) {
        if !self.visible {
            return;
        }
        if session.as_ref().map(|s| s.device.as_str()).unwrap_or("") != self.device {
            *self = Self::default();
            return;
        }
        while let Some(Ok(event)) = self.rx.as_ref().map(|rx| rx.try_recv()) {
            match event {
                Event::Qr(q) => self.code = Some(q),
                Event::Scanned(code) => self.digits = code,
                Event::Approved => self.approved = true,
                Event::Ended => {
                    *self = Self::default();
                    return;
                }
                Event::Error(e) => self.error = e,
            }
        }
        let modal = egui::Modal::new(egui::Id::unique("mobile_pair")).show(ctx, |ui| {
            let p = crate::theme::pal(ui);
            let remaining = 90u64.saturating_sub(self.started.map_or(0, |s| s.elapsed().as_secs()));
            let failed = !self.error.is_empty();
            let confirm = !failed && remaining > 0 && !self.approved && !self.digits.is_empty();
            ui.set_width(if confirm { 356. } else { 324. });
            ui.spacing_mut().item_spacing.y = 8.;
            ui.add_space(8.);
            ui.vertical_centered(|ui| {
                if confirm {
                    let (badge, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(50.), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(badge.center(), 25., p.accent.gamma_multiply(0.12));
                    crate::icons::paint_scaled(
                        ui.painter(),
                        crate::icons::Icon::Phone,
                        badge.center(),
                        p.accent,
                        1.5,
                    );
                }
                ui.label(
                    egui::RichText::new("连接手机端")
                        .size(if confirm { 21. } else { 19. })
                        .bold(),
                );
                if !confirm {
                    ui.add_space(4.);
                }
                if !failed && remaining > 0 {
                    ctx.request_repaint_after(Duration::from_secs(1));
                }
                if failed || remaining == 0 {
                    egui::Frame::new()
                        .fill(p.bubble)
                        .corner_radius(10.)
                        .inner_margin(14.)
                        .show(ui, |ui| {
                            ui.set_width(272.);
                            if failed {
                                ui.colored_label(p.bad, "暂时无法连接手机");
                                ui.label(&self.error);
                            } else {
                                ui.strong("二维码已过期");
                                ui.weak("请刷新二维码后重新扫码");
                            }
                        });
                } else if self.approved {
                    ui.spinner();
                    ui.colored_label(p.ok, "已允许登录，等待手机连接…");
                } else if confirm {
                    ui.label(
                        egui::RichText::new("请核对手机上的数字")
                            .size(15.)
                            .color(p.weak),
                    );
                    ui.add_space(6.);
                    let valid =
                        self.digits.len() == 6 && self.digits.bytes().all(|b| b.is_ascii_digit());
                    if valid {
                        let ink = if ui.visuals().dark_mode {
                            p.link
                        } else {
                            p.accent
                        };
                        let (row, _) =
                            ui.allocate_exact_size(egui::vec2(276., 48.), egui::Sense::hover());
                        for (i, digit) in self.digits.chars().enumerate() {
                            let x = row.left() + i as f32 * 45. + if i >= 3 { 11. } else { 0. };
                            let tile = egui::Rect::from_min_size(
                                egui::pos2(x, row.top()),
                                egui::vec2(40., 48.),
                            );
                            ui.painter().rect_filled(tile, 9., ink.gamma_multiply(0.11));
                            ui.painter().text(
                                tile.center(),
                                egui::Align2::CENTER_CENTER,
                                digit,
                                egui::FontId::proportional(30.),
                                ink,
                            );
                        }
                    } else {
                        ui.colored_label(p.bad, "配对码无效，请取消后重新扫码");
                    }
                    ui.add_space(4.);
                    ui.label(
                        egui::RichText::new(format!("仅允许本人登录 · 剩余 {remaining} 秒"))
                            .size(14.)
                            .color(p.weak),
                    );
                    ui.add_space(10.);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.;
                        ui.add_space(10.);
                        let cancel = egui::Button::new(
                            egui::RichText::new("取消配对").size(15.).color(p.text),
                        )
                        .corner_radius(9.)
                        .stroke(egui::Stroke::new(1., p.line))
                        .min_size(egui::vec2(112., 38.));
                        if ui.add(cancel).clicked() {
                            self.visible = false;
                        }
                        let allow = egui::Button::new(
                            egui::RichText::new("数字一致，允许登录")
                                .size(15.)
                                .bold()
                                .color(egui::Color32::WHITE),
                        )
                        .corner_radius(9.)
                        .fill(p.accent)
                        .stroke(egui::Stroke::NONE)
                        .min_size(egui::vec2(212., 38.));
                        if ui.add_enabled(valid, allow).clicked() {
                            if let Some(tx) = &self.commands {
                                let _ = tx.send(());
                            }
                        }
                    });
                    ui.add_space(10.);
                    return;
                } else if let Some(q) = &self.code {
                    ui.label("打开 V9 手机客户端，选择「扫码登录」");
                    let w = q.width();
                    let step = (224. / (w + 8) as f32).floor();
                    let size = (w + 8) as f32 * step;
                    let (rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, 6., egui::Color32::WHITE);
                    for y in 0..w {
                        for x in 0..w {
                            if q[(x, y)] == qrcode::Color::Dark {
                                let pos =
                                    rect.min + egui::vec2((x + 4) as f32, (y + 4) as f32) * step;
                                p.rect_filled(
                                    egui::Rect::from_min_size(pos, egui::Vec2::splat(step)),
                                    0.,
                                    egui::Color32::BLACK,
                                );
                            }
                        }
                    }
                    ui.add_space(10.);
                    ui.label(format!("一次有效 · {remaining} 秒后过期"));
                    ui.weak("扫码将登录当前账号，请勿分享二维码");
                } else {
                    ui.spinner();
                    ui.weak("正在获取二维码…");
                }
                ui.add_space(4.);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.spacing_mut().button_padding = egui::vec2(14., 6.);
                    if super::widgets::dialog_button(ui, "关闭", true).clicked() {
                        self.visible = false;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if session.is_some()
                            && (failed || remaining == 0 || (!self.approved && self.code.is_some()))
                        {
                            let retry = if failed || remaining == 0 {
                                super::widgets::primary_button(
                                    ui,
                                    if failed {
                                        "重新连接"
                                    } else {
                                        "刷新二维码"
                                    },
                                    true,
                                    &p,
                                )
                            } else {
                                super::widgets::dialog_button(ui, "刷新二维码", true).clicked()
                            };
                            if retry {
                                self.start(session);
                            }
                        }
                    });
                });
                ui.add_space(8.);
            });
        });
        if modal.should_close() || !self.visible {
            *self = Self::default()
        }
    }
}

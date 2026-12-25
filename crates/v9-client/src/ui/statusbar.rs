//! The status strip across the bottom of the window.

use super::*;

const STATUS_HEIGHT: f32 = 30.0;

impl App {
    pub(super) fn statusbar(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(10, 0));
        let code = self.state.code_mode;
        egui::Panel::bottom("window_status").exact_size(STATUS_HEIGHT).frame(frame).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                self.status_notices(ui, &p);
                self.status_usage(ui, &p);
                if !self.settings_open && code && self.code.file_front {
                    self.code.status_items(ui, &p);
                } else {
                    self.status_connection(ui, &p);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let (icon, label) = if self.settings_open {
                        (Icon::Gear, "Settings")
                    } else if code {
                        (Icon::ModeCode, "Code")
                    } else {
                        (Icon::Chat, "Chat")
                    };
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    icons::paint(ui.painter(), icon, rect, p.weak);
                    ui.label(RichText::new(tr(label)).small().color(p.text));
                    // while a remote session is open, its line takes the place of the memory curve
                    if self.remote.hosts().is_empty() && self.remote.viewers().iter().all(|v| matches!(v.status, crate::remote::manager::Status::Closed(_))) {
                        self.status_server_memory(ui, &p);
                    } else {
                        self.status_remote(ui, &p);
                    }
                });
            });
        });
    }

    fn status_connection(&self, ui: &mut egui::Ui, p: &theme::Palette) {
        let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id));
        let (status, color) = match thread {
            Some(t) if t.connecting => ("connecting…", p.accent),
            Some(t) if t.busy => ("working…", p.accent),
            Some(t) if t.live => ("connected", p.ok),
            _ => ("not connected", p.weak),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 3.0, color);
            ui.label(RichText::new(tr(status)).small().color(p.weak));
        });
    }

    fn status_usage(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id));
        let windows = thread.map_or(&[][..], |t| self.quota_windows(&t.connection));
        let context_usage = thread.and_then(|t| t.usage)
            .map(|(used, size)| (used as f32 / size.max(1) as f32).clamp(0.0, 1.0));
        let fraction = windows.first().map(|window| window.used as f32)
            .or(context_usage).unwrap_or(0.0).clamp(0.0, 1.0);
        let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(28.0), egui::Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Usage")));
        if !windows.is_empty() {
            quota_tip(&response, windows);
        } else if let Some(used) = context_usage {
            response.clone().tip(trf("Context window: {}% used", &[&format!("{:.0}", used * 100.0)]));
        } else {
            response.clone().tip(tr("Usage"));
        }
        if response.hovered() {
            ui.painter().rect_filled(rect, 8.0, p.bubble);
        }
        let color = if fraction >= 0.9 { p.bad } else if fraction >= 0.7 { p.warn_line } else { p.gauge };
        ring_gauge(ui.painter(), rect.center(), fraction, color, p.gauge_track);
        if response.clicked() {
            self.open_settings_page("Usage");
        }
    }
}

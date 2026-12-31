//! Rows and controls shared by the settings pages, and the About page.

use super::*;

/// The outcome of asking a proxy which agents it has.
pub(super) enum Sniff {
    Asking,
    Found(Vec<String>, Option<String>),
    Failed(String),
}

pub(super) fn about_page(ui: &mut egui::Ui, p: &theme::Palette, update: &crate::update::Shared) {
    use crate::update::Status;

    ui.add_space(14.0);
    ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
    ui.horizontal(|ui| {
        let id = egui::Id::unique("about_app_icon");
        let icon = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id)).or_else(|| {
            let image = attach::decode_bytes(include_bytes!("../../../../assets/icon-256.png")).ok()?;
            let icon = ui.ctx().load_texture("about_app_icon", image, egui::TextureOptions::LINEAR);
            ui.ctx().data_mut(|d| d.insert_temp(id, icon.clone()));
            Some(icon)
        });
        if let Some(icon) = icon {
            ui.image((icon.id(), egui::vec2(56.0, 56.0)));
        }
        ui.vertical(|ui| {
            ui.label(RichText::new("V9 Code").size(22.0).bold().color(p.text));
            ui.label(RichText::new(tr("Desktop client for coding agents")).color(p.weak));
        });
    });
    ui.add_space(14.0);
    let status = update.status.lock().unwrap().clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(egui::vec2(58.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(58.0);
            ui.label(RichText::new(tr("Version")).color(p.weak));
        });
        let link = egui::Link::new(env!("CARGO_PKG_VERSION"));
        if ui.add_enabled(!matches!(status, Status::Checking), link).tip(tr("Check for updates")).clicked() {
            update.check();
            ui.ctx().request_repaint();
        }
        match &status {
            Status::Idle => {
                if dialog_button(ui, tr("Check for updates"), true).clicked() {
                    update.check();
                }
            }
            Status::Checking => {
                ui.spinner();
                ui.weak(tr("Checking for updates…"));
            }
            Status::Current => { ui.colored_label(p.ok, tr("Up to date")); }
            Status::Failed => { ui.colored_label(p.bad, tr("Check failed. Click the version to retry.")); }
            Status::Available(u) => {
                ui.hyperlink_to(format!("{} {}", tr("Update"), u.version), &u.url);
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.allocate_ui_with_layout(egui::vec2(58.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(58.0);
            ui.label(RichText::new(tr("Author")).color(p.weak));
        });
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label("木匠");
        ui.hyperlink_to("（card126@gmail.com）", "mailto:card126@gmail.com");
    });

    ui.add_space(22.0);
    ui.label(RichText::new(tr("Technology")).size(16.0).bold());
    ui.add_space(4.0);
    egui::Frame::new().fill(p.side).corner_radius(12).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (i, (name, role)) in [
            ("Rust", "Core application logic"),
            ("eframe + egui", "Desktop windows and interface"),
            ("Tokio", "Asynchronous tasks and network I/O"),
            ("ACP", "Agent Client Protocol for communicating with coding agents"),
        ].into_iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            if ui.available_width() < 320.0 {
                ui.strong(name);
                ui.label(RichText::new(tr(role)).color(p.weak));
            } else {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(124.0, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(124.0);
                        ui.strong(name);
                    });
                    ui.add(egui::Label::new(RichText::new(tr(role)).color(p.weak)).wrap());
                });
            }
        }
    });
}

pub(super) struct SettingsPage {
    pub(super) title: &'static str,
    pub(super) hint: &'static str,
    pub(super) icon: Icon,
    pub(super) group: u8,
}

pub(super) const SETTINGS_PAGES: [SettingsPage; 12] = [
    SettingsPage { title: "Account", hint: "", icon: Icon::User, group: 0 },
    SettingsPage { title: "Connections", hint: "", icon: Icon::Link, group: 1 },
    SettingsPage { title: "Self-hosted GitLab", hint: "", icon: Icon::Branch, group: 1 },
    SettingsPage { title: "Usage", hint: "Quota and free resets by agent.", icon: Icon::Diff, group: 1 },
    SettingsPage { title: "Appearance", hint: "", icon: Icon::Palette, group: 2 },
    SettingsPage { title: "Editor", hint: "", icon: Icon::Code, group: 2 },
    SettingsPage { title: "Terminal", hint: "", icon: Icon::Terminal, group: 2 },
    SettingsPage { title: "Agents", hint: "", icon: Icon::Sparkle, group: 2 },
    SettingsPage { title: "Skills", hint: "", icon: Icon::Plug, group: 2 },
    SettingsPage { title: "Speech recognition", hint: "", icon: Icon::Mic, group: 2 },
    SettingsPage { title: "Language", hint: "", icon: Icon::Translate, group: 2 },
    SettingsPage { title: "About Us", hint: "", icon: Icon::Globe, group: 3 },
];

/// One setting: title and description on the left, its control on the right, a hairline below.
pub(super) fn setting_row(ui: &mut egui::Ui, p: &theme::Palette, title: &str, desc: &str, control: impl FnOnce(&mut egui::Ui)) {
    setting_row_with(ui, p, title, desc, 0.55, control);
}

/// A setting row whose text takes `frac` of the width: a wide one for a small control such as a switch.
pub(super) fn setting_row_with(ui: &mut egui::Ui, p: &theme::Palette, title: &str, desc: &str, frac: f32, control: impl FnOnce(&mut egui::Ui)) {
    row_frame(ui, p, |ui| {
        let labels = |ui: &mut egui::Ui| {
            ui.label(RichText::new(title).size(14.0));
            if !desc.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(desc).color(p.weak));
            }
        };
        if ui.available_width() < 470.0 {
            labels(ui);
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 28.0), egui::Layout::right_to_left(egui::Align::Center), control);
        } else {
            split_row(ui, frac, labels, control);
        }
    });
}

/// Text on the left (`frac` of the width), a control on the right, both centred on the row's height.
pub(super) fn split_row(ui: &mut egui::Ui, frac: f32, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let total = ui.available_width();
        let left_w = (total * frac).max(120.0);
        let h = ui.allocate_ui_with_layout(egui::vec2(left_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(left_w);
            left(ui)
        }).response.rect.height();
        ui.allocate_ui_with_layout(egui::vec2((total - left_w - 8.0).max(0.0), h), egui::Layout::right_to_left(egui::Align::Center), right);
    });
}

/// Vertical padding and a hairline under a row.
pub(super) fn row_frame(ui: &mut egui::Ui, p: &theme::Palette, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(16.0);
    content(ui);
    ui.add_space(16.0);
    let y = ui.cursor().top();
    let r = ui.max_rect();
    ui.painter().hline(r.x_range(), y, egui::Stroke::new(1.0, p.line.gamma_multiply(0.6)));
}

/// A row with a number field. Returns the value when a number within `range` was typed; the field
/// shows the current value again once it loses focus.
pub(super) fn number_row(ui: &mut egui::Ui, p: &theme::Palette, title: &str, desc: &str, current: f32, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    let id = ui.make_persistent_id(("number_row", title));
    let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.to_string());
    let mut typed = None;
    setting_row(ui, p, title, desc, |ui| {
        let r = crate::theme::input(ui, egui::TextEdit::singleline(&mut text).desired_width(72.0).margin(Margin::symmetric(8, 6)));
        if r.changed() {
            typed = text.trim().parse::<f32>().ok().filter(|v| range.contains(v));
        }
        if r.has_focus() {
            ui.data_mut(|d| d.insert_temp(id, text.clone()));
        } else {
            ui.data_mut(|d| d.remove::<String>(id));
        }
    });
    typed
}

/// A row of exclusive choices in one rounded track; the chosen one is raised.
pub(super) fn segmented(ui: &mut egui::Ui, p: &theme::Palette, current: &mut String, options: &[(&str, &str)]) {
    egui::Frame::new().fill(p.card).corner_radius(10).inner_margin(Margin::same(3)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        // right_to_left lays out backwards: add the last option first so the order reads left to right
        for (value, label) in options.iter().rev() {
            let selected = current.as_str() == *value;
            let galley = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::proportional(14.0), if selected { p.text } else { p.weak });
            let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 18.0, 24.0), egui::Sense::click());
            if selected {
                ui.painter().rect(r, 8, p.bg, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            }
            ui.painter().galley(r.center() - galley.size() / 2.0, galley, p.text);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *current = value.to_string();
            }
        }
    });
}

/// The round switch of the Skills page (its knob slides): blue with the knob at the right when on, grey at the left when
/// off. Returns its click response.
pub(super) fn switch(ui: &mut egui::Ui, p: &theme::Palette, id: impl std::hash::Hash + std::fmt::Debug, on: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::hover());
    paint_switch(ui, p, ui.make_persistent_id(id), rect, on)
}

/// Draws the switch in `rect` and makes it clickable.
pub(super) fn paint_switch(ui: &mut egui::Ui, p: &theme::Palette, id: egui::Id, rect: egui::Rect, on: bool) -> egui::Response {
    let resp = ui.interact(rect, id, egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    // slides between the two ends and fades its colour, over a short moment
    let t = ui.ctx().animate_bool_with_time(id.with("slide"), on, 0.15);
    ui.painter().rect_filled(rect, 11.0, p.line.lerp_to_gamma(p.accent, t));
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 8.5, egui::Color32::WHITE);
    resp
}

/// A row with a switch. Returns the new value when it was changed.
pub(super) fn toggle_row(ui: &mut egui::Ui, p: &theme::Palette, title: &str, desc: &str, current: bool) -> Option<bool> {
    let mut clicked = false;
    // a switch is small: the text gets almost the whole row
    setting_row_with(ui, p, title, desc, 0.88, |ui| {
        clicked = switch(ui, p, ("toggle", title), current).clicked();
    });
    clicked.then_some(!current)
}

//! Usage and quota widgets and the time/token formatting they use.

use super::*;

/// 53_000 -> "53k", 1_200_000 -> "1.2M".
pub(super) fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{}k", (n as f64 / 1000.0).round() as u64),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

pub(super) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Milliseconds since 1970: what puts changes of a message in order.
pub(super) fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

type QuotaWindow = crate::model::QuotaWindow;

impl App {
    pub(super) fn quota_windows(&self, connection: &str) -> &[QuotaWindow] {
        self.agent_usage
            .get(connection)
            .zip(self.state.connection(connection))
            .filter(|(usage, connection)| usage.matches_link(&connection.link()))
            .and_then(|(usage, _)| usage.windows())
            .unwrap_or_else(|| {
                self.state.limits.iter().find(|(id, _)| id == connection)
                    .map_or(&[], |(_, windows)| windows.as_slice())
            })
    }
}

// Keep the account-wide windows first, and preserve the reported order of any other limits.
fn quota_windows_in_order(windows: &[QuotaWindow]) -> impl Iterator<Item = &QuotaWindow> {
    (0..3).flat_map(move |rank| {
        windows.iter().filter(move |window| {
            rank == match window.window.as_str() {
                "five_hour" => 0,
                "seven_day" => 1,
                _ => 2,
            }
        })
    })
}

pub(super) fn quota_title(window: &str) -> String {
    // Additional Codex limits can include the model name before the window identifier.
    let (prefix, id) = window.rsplit_once(" · ").unwrap_or(("", window));
    let title = match id {
        "five_hour" => tr("5-hour limit").to_owned(),
        "seven_day" => tr("Weekly limit").to_owned(),
        "Current session" => tr(id).to_owned(),
        "This week" => tr(id).to_owned(),
        other => other.replace('_', " "),
    };
    if prefix.is_empty() { title } else { format!("{prefix} · {title}") }
}

fn remaining_label(remaining: f64) -> String {
    trf("{}% remaining", &[&format!("{:.0}", remaining * 100.0)])
}

fn reset_countdown(at: u64, now: u64) -> String {
    if at == 0 {
        return tr("Reset time unavailable").to_owned();
    }
    if at <= now {
        return tr("Resets soon").to_owned();
    }

    let minutes = (at - now).div_ceil(60);
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours, minutes) {
        (0, 0, m) => trf("Resets in {} min", &[&m.to_string()]),
        (0, h, 0) => trf("Resets in {} hr", &[&h.to_string()]),
        (0, h, m) => trf("Resets in {} hr {} min", &[&h.to_string(), &m.to_string()]),
        (d, 0, _) => trf("Resets in {} d", &[&d.to_string()]),
        (d, h, _) => trf("Resets in {} d {} hr", &[&d.to_string(), &h.to_string()]),
    }
}

pub(super) fn quota_card(ui: &mut egui::Ui, p: &theme::Palette, windows: &[QuotaWindow]) {
    let now = now_secs();
    if let Some(next_tick) = windows.iter()
        .filter(|window| window.resets_at > now)
        .map(|window| (window.resets_at - now - 1) % 60 + 1)
        .min()
    {
        ui.ctx().request_repaint_after(Duration::from_secs(next_tick));
    }

    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(1.0, p.bubble))
        .corner_radius(16)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);
            for (index, window) in quota_windows_in_order(windows).enumerate() {
                if index > 0 {
                    ui.add_space(16.0);
                }
                let remaining = 1.0 - window.used.clamp(0.0, 1.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 0.0),
                    egui::Layout::right_to_left(egui::Align::TOP),
                    |ui| {
                        let percentage = RichText::new(remaining_label(remaining))
                            .size(13.0).line_height(Some(20.0)).color(p.text);
                        ui.add(egui::Label::new(percentage).extend());
                        ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                            let title = RichText::new(quota_title(&window.window))
                                .size(14.0).line_height(Some(20.0)).bold();
                            ui.add(egui::Label::new(title).wrap());
                        });
                    },
                );
                ui.add_space(8.0);
                let (track, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 6.0),
                    egui::Sense::hover(),
                );
                let painter = ui.painter();
                painter.rect_filled(track, 3, p.gauge_track);
                let fill_right = track.left() + track.width() * remaining as f32;
                if fill_right > track.left() {
                    let mut fill_clip = track;
                    fill_clip.set_right(fill_right);
                    painter.with_clip_rect(fill_clip).rect_filled(track, 3, p.text);
                }
                ui.add_space(7.0);
                ui.label(RichText::new(reset_countdown(window.resets_at, now))
                    .size(12.5).line_height(Some(18.0)).color(p.weak));
            }
        });
}

pub(super) fn quota_tip(response: &egui::Response, windows: &[QuotaWindow]) {
    response.clone().tip_aligned(egui::RectAlign::TOP_END, || {
        quota_windows_in_order(windows).map(|window| {
            let title = quota_title(&window.window);
            let remaining = remaining_label(1.0 - window.used.clamp(0.0, 1.0));
            format!("{title} · {remaining}")
        }).collect::<Vec<_>>().join("\n")
    });
}

/// A ring filled clockwise from the top up to `frac`.
pub(super) fn ring_gauge(painter: &egui::Painter, c: egui::Pos2, frac: f32, color: Color32, track: Color32) {
    const STROKE_WIDTH: f32 = 2.0;
    const RADIUS: f32 = 8.0 - STROKE_WIDTH / 2.0;
    const SEGMENTS: usize = 48;

    let point = |fraction: f32| {
        let angle = -std::f32::consts::FRAC_PI_2 + fraction * std::f32::consts::TAU;
        c + egui::vec2(angle.cos(), angle.sin()) * RADIUS
    };
    // egui's circle stroke sits outside its radius. Use paths for both centered strokes.
    let ring = (0..SEGMENTS).map(|k| point(k as f32 / SEGMENTS as f32)).collect();
    let ring_color = if frac >= 1.0 { color } else { track };
    painter.add(egui::Shape::closed_line(ring, egui::Stroke::new(STROKE_WIDTH, ring_color)));

    if frac > 0.0 && frac < 1.0 {
        let steps = ((frac * SEGMENTS as f32).ceil() as usize).max(2);
        let arc = (0..=steps).map(|k| point(frac * k as f32 / steps as f32)).collect();
        painter.add(egui::Shape::line(arc, egui::Stroke::new(STROKE_WIDTH, color)));
    }
}

pub(super) const UPDATE_BUTTON_SIZE: f32 = 28.0;



/// Show the target version on hover and open its release page on click.
pub(super) fn update_button(ui: &mut egui::Ui, u: &crate::update::Update, p: &theme::Palette) {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(UPDATE_BUTTON_SIZE), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = if resp.hovered() || resp.has_focus() { p.text } else { p.weak };
    icons::paint(ui.painter(), Icon::Download, rect, ink);
    resp.clone().tip(format!("{} v{}", tr("Update"), u.version));
    if resp.clicked() {
        crate::code::open_external(std::path::Path::new(&u.url), false);
    }
}

/// A small ring showing how full the context window is; click it for the numbers.
pub(super) fn context_usage_ring(ui: &mut egui::Ui, used: u64, size: u64, p: &theme::Palette) {
    let frac = (used as f32 / size.max(1) as f32).clamp(0.0, 1.0);
    let color = if frac >= 0.9 { p.bad } else if frac >= 0.7 { p.warn_line } else { p.gauge };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !egui::Popup::is_id_open(ui.ctx(), resp.id.with("popup")) {
        resp.clone().tip(trf("Context window: {}% used", &[&format!("{:.0}", frac * 100.0)]));
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    ring_gauge(ui.painter(), rect.center(), frac, color, p.gauge_track);
    if std::env::var_os("V9_DEMO_USAGE").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_USAGE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
    }
    let frame = egui::Frame::popup(ui.style()).inner_margin(Margin::symmetric(18, 14));
    egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).gap(8.0).frame(frame).show(|ui| {
        ui.set_width(300.0);
        ui.label(RichText::new(tr("Context window")).color(p.weak));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Used in this conversation")).size(15.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{}%", (frac * 100.0).round() as u32)).size(15.0));
                ui.label(RichText::new(format!("{} / {}", tokens(used), tokens(size))).color(p.weak));
            });
        });
        ui.add_space(6.0);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
        ui.painter().rect_filled(bar, 3.0, p.line);
        ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, bar.height())), 3.0, color);
    });
}

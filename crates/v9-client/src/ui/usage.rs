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

/// "2:00 PM" (English) or "14:00" (Chinese) for a unix time, on the local clock.
fn clock_text(at: u64) -> String {
    let local = (at as i64 + crate::model::local_offset()).max(0) as u64;
    let (h, m) = (local % 86_400 / 3600, local % 3600 / 60);
    match i18n::current() {
        i18n::Lang::Zh => format!("{h:02}:{m:02}"),
        i18n::Lang::En => format!("{}:{m:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" }),
    }
}

/// "Resets at 2:00 PM" today, "Resets Tuesday 12:00 PM" on another day.
fn resets_text(at: u64) -> String {
    let day = |t: u64| ((t as i64 + crate::model::local_offset()).max(0) / 86_400) as u64;
    let time = clock_text(at);
    if day(at) == day(now_secs()) {
        return trf("Resets at {}", &[&time]);
    }
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    // 1970-01-01 was a Thursday
    let name = DAYS[((day(at) + 4) % 7) as usize];
    trf("Resets {} {}", &[tr(name), &time])
}

/// "2 hr 36 min" / "1 hr" / "12 min" for a span in seconds.
fn span_text(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, m) => trf("{} min", &[&m.to_string()]),
        (h, 0) => trf("{} hr", &[&h.to_string()]),
        (h, m) => format!("{} {}", trf("{} hr", &[&h.to_string()]), trf("{} min", &[&m.to_string()])),
    }
}

/// One quota window: its name and reset time, a bar of the share used with a tick for how far the
/// window itself has run, and the percentage.
pub(super) fn quota_row(ui: &mut egui::Ui, p: &theme::Palette, w: &crate::model::QuotaWindow) {
    let (title, len) = match w.window.as_str() {
        "five_hour" => (tr("Current session").to_string(), 5 * 3600),
        "seven_day" => (tr("This week").to_string(), 7 * 86_400),
        other => (other.replace('_', " "), 0),
    };
    let now = now_secs();
    let remaining = w.resets_at.saturating_sub(now);
    let elapsed_frac = if len > 0 { 1.0 - (remaining.min(len) as f32 / len as f32) } else { 0.0 };
    let caption = if len == 0 {
        String::new()
    } else if len > 86_400 {
        let day = ((len - remaining.min(len)) / 86_400 + 1).min(len / 86_400);
        trf("Now: day {} of {}", &[&day.to_string(), &(len / 86_400).to_string()])
    } else {
        trf("Now: {} of {}", &[&span_text(len - remaining.min(len)), &span_text(len)])
    };
    let used = w.used.clamp(0.0, 1.0) as f32;
    let width = ui.available_width();
    let compact = width < 530.0;
    let (row, response) = ui.allocate_exact_size(egui::vec2(width, if compact { 100.0 } else { 66.0 }), egui::Sense::hover());
    let painter = ui.painter();
    let hover = ui.ctx().animate_bool_with_time(response.id.with("quota_hover"), response.hovered(), 0.14);
    let bg = p.card.lerp_to_gamma(p.bubble, 0.75 * hover);
    let detail = p.weak.lerp_to_gamma(p.text, 0.45 * hover);
    painter.rect_filled(row.shrink2(egui::vec2(0.0, 2.0)), 8.0, bg);
    let left = row.left() + 10.0;
    let right = row.right() - 10.0;
    let center = row.top() + 29.0;
    let bar_left = if compact { left } else { left + (width * 0.30).max(190.0) };
    let bar_right = if compact { right } else { right - width * 0.12 };
    let y = if compact { row.top() + 62.0 } else { center };
    let bar = egui::Rect::from_min_max(egui::pos2(bar_left, y - 4.0), egui::pos2(bar_right, y + 4.0));
    let label_right = if compact { right - 48.0 } else { bar_left - 8.0 };
    let labels = painter.with_clip_rect(row.intersect(ui.clip_rect()).intersect(egui::Rect::everything_left_of(label_right)));
    let font = egui::FontId::proportional;
    labels.text(egui::pos2(left, center - 11.0), egui::Align2::LEFT_CENTER, title, font(14.0), p.text);
    if w.resets_at > 0 {
        labels.text(egui::pos2(left, center + 11.0), egui::Align2::LEFT_CENTER, resets_text(w.resets_at), font(13.0), detail);
    }
    painter.text(egui::pos2(right, center), egui::Align2::RIGHT_CENTER, format!("{:.0}%", used * 100.0), font(13.0), detail);
    if bar.width() <= 0.0 {
        return;
    }
    let blue = Color32::from_rgb(35, 128, 230);
    let track = if used > 0.0 { blue } else { p.weak };
    painter.rect(bar, 4.0, track.gamma_multiply(0.12), egui::Stroke::new(1.0, p.text.gamma_multiply(0.06)), egui::StrokeKind::Inside);
    if used > 0.0 {
        let mut fill = bar;
        fill.set_width(bar.width() * used);
        painter.rect_filled(fill, 4.0, blue);
    }
    if len > 0 && w.resets_at > 0 {
        let x = bar.left() + bar.width() * elapsed_frac;
        let tick = egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(2.0, 16.0));
        painter.rect_filled(tick.expand(1.0), 2.0, bg);
        painter.rect_filled(tick, 1.0, p.text);
        let text = painter.layout_no_wrap(caption, font(12.5), detail);
        let start = (x - text.size().x / 2.0).clamp(bar.left(), (bar.right() - text.size().x).max(bar.left()));
        painter.galley(egui::pos2(start, y + 11.0), text, detail);
    }
}

/// A ring of radius `r` filled clockwise from the top up to `frac`.
pub(super) fn ring_gauge(painter: &egui::Painter, c: egui::Pos2, frac: f32, color: Color32, track: Color32) {
    let r = 6.75; // 16 pt outer diameter including the 2.5 pt stroke
    painter.circle_stroke(c, r, egui::Stroke::new(2.5, track));
    if frac > 0.0 {
        let steps = ((frac * 48.0).ceil() as usize).max(2);
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|k| {
                let a = -std::f32::consts::FRAC_PI_2 + frac * std::f32::consts::TAU * k as f32 / steps as f32;
                c + egui::vec2(a.cos(), a.sin()) * r
            })
            .collect();
        painter.add(egui::Shape::line(pts, egui::Stroke::new(2.5, color)));
    }
}

pub(super) const UPDATE_BUTTON_SIZE: f32 = 28.0;



/// Show the target version on hover and open its release page on click.
pub(super) fn update_button(ui: &mut egui::Ui, u: &crate::update::Update, p: &theme::Palette) {
    let (rect, resp) = ui.allocate_exact_size(egui::Vec2::splat(UPDATE_BUTTON_SIZE), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = if resp.hovered() || resp.has_focus() { p.text } else { p.weak };
    icons::paint(ui.painter(), Icon::Download, rect, ink);
    resp.clone().on_hover_text(format!("{} v{}", tr("Update"), u.version));
    if resp.clicked() {
        crate::code::open_external(std::path::Path::new(&u.url), false);
    }
}

/// A small ring showing how full the context window is; click it for the numbers.
pub(super) fn usage_ring(ui: &mut egui::Ui, used: u64, size: u64, p: &theme::Palette) {
    let frac = (used as f32 / size.max(1) as f32).clamp(0.0, 1.0);
    let color = if frac >= 0.9 { p.bad } else if frac >= 0.7 { p.warn_line } else { p.gauge };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(trf("Context window: {}% used", &[&format!("{}", (frac * 100.0).round() as u32)]));
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble);
    }
    ring_gauge(ui.painter(), rect.center(), frac, color, p.gauge_track);
    if std::env::var_os("V9_DEMO_USAGE").is_some() && ui.ctx().cumulative_frame_nr() > 20 && !DEMO_USAGE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
    }
    let frame = egui::Frame::popup(ui.style()).corner_radius(16).inner_margin(Margin::symmetric(18, 14));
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

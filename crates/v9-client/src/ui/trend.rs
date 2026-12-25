//! Server memory trends for the connections settings and status bar.

use super::*;

/// What a server said about its memory the last time it was asked.
pub(super) struct ServerStats {
    pub asked: Instant,
    pub pending: bool,
    /// `None` until the first answer.
    pub result: Option<Result<Vec<[u64; 5]>, String>>,
}

const STATUS_REFRESH: Duration = Duration::from_secs(10);
const SETTINGS_REFRESH: Duration = Duration::from_secs(60);
const ERROR_RETRY: Duration = Duration::from_secs(5 * 60);
const SHORT_WINDOW: u64 = 30 * 60;
const STATUS_CHART_SIZE: egui::Vec2 = egui::vec2(84.0, 18.0);
/// The snow shown for a chart without data: how many dots, and how long each picture stays.
const SNOW_DOTS: usize = 26;
const SNOW_FRAME: Duration = Duration::from_millis(130);

/// `47.84.90.121` for `47.84.90.121:9765`, `ws://host:1/x` and `host`.
pub(super) fn host_of(address: &str) -> String {
    let a = address.trim();
    let a = a.split_once("://").map_or(a, |(_, r)| r);
    let a = a.split('/').next().unwrap_or(a);
    if let Some(rest) = a.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest).to_string();
    }
    match a.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) && !h.contains(':') => h.to_string(),
        _ => a.to_string(),
    }
}

fn span(secs: u64) -> String {
    match secs {
        0..=5399 => trf("{} min", &[&(secs / 60).max(1).to_string()]),
        5400..=172_799 => trf("{} hr", &[&((secs as f64 / 3600.0).round() as u64).to_string()]),
        _ => trf("{} days", &[&((secs as f64 / 86_400.0).round() as u64).to_string()]),
    }
}

/// A scale mark: whole MiB (one decimal below 10 when it is not whole), GiB for a scale over 2 GiB.
fn axis(v: f64, top: f64) -> String {
    if top >= 2048.0 {
        let g = v / 1024.0;
        return if (g - g.round()).abs() < 0.05 { format!("{:.0} GiB", g) } else { format!("{g:.1} GiB") };
    }
    if v < 10.0 && (v - v.round()).abs() > 0.05 {
        format!("{v:.1} MiB")
    } else {
        format!("{v:.0} MiB")
    }
}

fn mib(v: f64) -> String {
    if v >= 1024.0 {
        format!("{:.2} GiB", v / 1024.0)
    } else {
        format!("{:.0} MiB", v)
    }
}

/// The stretch of time a chart shows, the gap between its vertical lines, and how many lines apart the clock is written.
#[derive(Clone, Copy)]
struct Range {
    window: u64,
    grid: u64,
    label_every: u64,
}

fn range_of(key: &str) -> Range {
    match key {
        "30m" => Range { window: SHORT_WINDOW, grid: 300, label_every: 2 },
        "24h" => Range { window: 86_400, grid: 7200, label_every: 3 },
        _ => Range { window: 3600, grid: 600, label_every: 2 },
    }
}

/// "14:20" on the local clock.
fn clock(t: u64) -> String {
    let local = (t as i64 + crate::model::local_offset()).max(0) as u64;
    format!("{:02}:{:02}", local % 86_400 / 3600, local % 3600 / 60)
}

/// The smallest round number (1, 2, 2.5, 5 times a power of ten) that is at least `v`: the top of the scale.
fn nice_top(v: f64) -> f64 {
    let v = v.max(1.0);
    let mag = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|t| *t >= v).unwrap_or(10.0 * mag)
}

/// One line of the chart: what it is, its samples (unix seconds, MiB) and its colour.
struct Series<'a> {
    title: &'a str,
    points: &'a [(u64, f64)],
    color: Color32,
}

/// Two lines on one grid over the chosen range: a vertical line every `grid` (the right edge is the
/// latest sample) and horizontal ones at quarters. Each line has its own scale from 0, written in its
/// colour (the first at the left, the second at the right), since one is hundreds of times the other.
/// Above the grid: each line's latest and highest value.
fn chart(ui: &mut egui::Ui, p: &theme::Palette, range: Range, lines: [Series; 2]) {
    let Some(end) = lines.iter().filter_map(|l| l.points.last()).map(|s| s.0).max() else { return };
    let Range { window, grid: step, label_every } = range;
    let start = end.saturating_sub(window);
    let shown: Vec<Vec<(u64, f64)>> = lines.iter().map(|l| l.points.iter().copied().filter(|(t, _)| *t >= start).collect()).collect();
    let peaks: Vec<f64> = shown.iter().map(|v| v.iter().fold(0.0f64, |m, (_, x)| m.max(*x))).collect();
    let tops: Vec<f64> = peaks.iter().map(|m| nice_top(m * 1.1)).collect();
    let width = ui.available_width();
    let head = 44.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, head + 160.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, p.card);
    let plot = egui::Rect::from_min_max(rect.min + egui::vec2(66.0, head + 6.0), rect.max - egui::vec2(66.0, 24.0));
    let x_of = |t: u64| plot.left() + plot.width() * (t.saturating_sub(start)) as f32 / window as f32;
    let y_of = |k: usize, v: f64| plot.bottom() - plot.height() * (v / tops[k]).clamp(0.0, 1.0) as f32;
    let strong = egui::Stroke::new(1.0, p.line.gamma_multiply(0.55));
    let faint = egui::Stroke::new(1.0, p.line.gamma_multiply(0.3));
    let small = egui::FontId::proportional(11.0);
    // the legend: a dot, the name, the latest value and the highest
    for (k, l) in lines.iter().enumerate() {
        let y = rect.top() + 10.0 + 18.0 * k as f32;
        painter.circle_filled(egui::pos2(rect.left() + 18.0, y + 8.0), 4.0, l.color);
        painter.text(egui::pos2(rect.left() + 30.0, y), egui::Align2::LEFT_TOP, l.title, egui::FontId::proportional(13.0), p.text);
        let now = l.points.last().map_or(0.0, |s| s.1);
        painter.text(egui::pos2(rect.right() - 12.0, y + 1.0), egui::Align2::RIGHT_TOP, format!("{}  ·  {} {}", mib(now), tr("Peak"), mib(peaks[k])), egui::FontId::proportional(12.5), p.weak);
    }
    // horizontal: quarters of each scale, the first labelled at the left, the second at the right
    for i in 0..=4 {
        let y = plot.bottom() - plot.height() * i as f32 / 4.0;
        painter.hline(plot.x_range(), y, if i == 0 { strong } else { faint });
        painter.text(egui::pos2(plot.left() - 6.0, y), egui::Align2::RIGHT_CENTER, axis(tops[0] * i as f64 / 4.0, tops[0]), small.clone(), lines[0].color.gamma_multiply(0.85));
        painter.text(egui::pos2(plot.right() + 6.0, y), egui::Align2::LEFT_CENTER, axis(tops[1] * i as f64 / 4.0, tops[1]), small.clone(), lines[1].color.gamma_multiply(0.85));
    }
    // vertical: every `step` counted back from the latest sample, with the clock under some
    let n = window / step;
    for i in 0..=n {
        if end < i * step {
            continue;
        }
        let t = end - i * step;
        let x = x_of(t.max(start)).clamp(plot.left(), plot.right());
        painter.vline(x, plot.y_range(), if i == 0 || i == n { strong } else { faint });
        if i % label_every == 0 {
            let align = match i {
                0 => egui::Align2::RIGHT_TOP,
                _ if i == n => egui::Align2::LEFT_TOP,
                _ => egui::Align2::CENTER_TOP,
            };
            painter.text(egui::pos2(x, plot.bottom() + 5.0), align, clock(t), small.clone(), p.weak);
        }
    }
    for (k, l) in lines.iter().enumerate() {
        let pts: Vec<egui::Pos2> = shown[k].iter().map(|(t, v)| egui::pos2(x_of(*t), y_of(k, *v))).collect();
        if pts.len() > 1 {
            painter.add(egui::Shape::line(pts.clone(), egui::Stroke::new(1.8, l.color)));
        }
        if let Some(last) = pts.last() {
            painter.circle_filled(*last, 3.0, l.color);
        }
    }
    if let Some(pos) = response.hover_pos().filter(|q| plot.expand2(egui::vec2(6.0, 0.0)).contains(*q)) {
        // the sample nearest the pointer in time; both lines are sampled together
        let nearest = shown[0].iter().min_by(|a, b| (x_of(a.0) - pos.x).abs().total_cmp(&(x_of(b.0) - pos.x).abs())).map(|s| s.0);
        if let Some(t) = nearest {
            painter.vline(x_of(t), plot.y_range(), egui::Stroke::new(1.0, p.weak.gamma_multiply(0.6)));
            let mut tip = clock(t);
            for (k, l) in lines.iter().enumerate() {
                if let Some(&(_, v)) = shown[k].iter().find(|(x, _)| *x == t) {
                    painter.circle_filled(egui::pos2(x_of(t), y_of(k, v)), 4.0, l.color);
                    tip.push_str(&format!("\n{}  {}", l.title, mib(v)));
                }
            }
            response.tip(tip);
        }
    }
}

/// Draws the recent service-memory samples and returns the latest value in MiB.
fn status_memory_line(painter: &egui::Painter, plot: egui::Rect, samples: &[[u64; 5]], now: u64, color: Color32) -> Option<f64> {
    let start = now.saturating_sub(SHORT_WINDOW);
    let recent = samples.iter().rev().take_while(|sample| sample[0] >= start)
        .filter(|sample| sample[0] <= now);
    let latest = recent.clone().next()?[2] as f64;
    let (low, high) = recent.clone().fold((latest, latest), |(low, high), sample| {
        let value = sample[2] as f64;
        (low.min(value), high.max(value))
    });
    // Leave room for small fluctuations without stretching each one to fill the chart.
    let span = (high - low).max(high * 0.1).max(1.0);
    let mid = (low + high) / 2.0;
    let mut points: Vec<_> = recent.map(|sample| {
        let x = plot.right() - plot.width() * (now - sample[0]) as f32 / SHORT_WINDOW as f32;
        let y = plot.center().y - plot.height() * ((sample[2] as f64 - mid) / span) as f32;
        egui::pos2(x, y)
    }).collect();
    let last = points.first().copied()?;
    if points.len() > 1 {
        points.reverse();
        painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
    }
    painter.circle_filled(last, 1.6, color);
    Some(latest)
}

/// The dots of one picture of snow: `(x, y, strength)`, each in 0..1, scattered differently for every
/// `picture` number and the same for the same one.
fn snow_dots(picture: u64, count: usize) -> Vec<(f32, f32, f32)> {
    // splitmix64: a few good-looking random numbers from a counter
    let mut state = picture.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    let mut next = move || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    };
    (0..count).map(|_| (next(), next(), next())).collect()
}

impl App {
    fn refresh_server_stats(&mut self, ctx: &egui::Context, host: &str, connection_id: &str, refresh: Duration) {
        if let Some(stats) = self.server_stats.get(host) {
            // The backend requests a repaint when the response arrives.
            if stats.pending {
                return;
            }
            let interval = if matches!(stats.result, Some(Err(_))) { ERROR_RETRY } else { refresh };
            let delay = interval.saturating_sub(stats.asked.elapsed());
            if !delay.is_zero() {
                ctx.request_repaint_after(delay);
                return;
            }
        }
        let Some(connection) = self.state.connection(connection_id) else { return };
        let link = connection.link();
        let asked = Instant::now();
        self.server_stats.entry(host.to_owned()).and_modify(|stats| {
            stats.asked = asked;
            stats.pending = true;
        }).or_insert(ServerStats { asked, pending: true, result: None });
        self.backend.send(Cmd::Stats { host: host.to_owned(), link });
    }

    pub(super) fn status_server_memory(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let (rect, response) = ui.allocate_exact_size(STATUS_CHART_SIZE, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let plot = rect.shrink(2.0);
        let connection = self.state.selected.as_deref().and_then(|id| self.target_connection(id))
            .or_else(|| self.connection_for_new());
        let server = connection.as_ref().and_then(|id| self.state.connection(id).map(|c| (id, host_of(&c.address))))
            .filter(|(_, host)| !host.is_empty());
        let status = if let Some((id, host)) = server {
            self.refresh_server_stats(ui.ctx(), &host, id, STATUS_REFRESH);
            match self.server_stats.get(&host).and_then(|stats| stats.result.as_ref()) {
                Some(Ok(samples)) => {
                    if let Some(latest) = status_memory_line(&painter, plot, samples, now_secs(), p.ok) {
                        if response.hovered() {
                            response.tip(format!("{}\n{} · {}", tr("Server memory · Last 30 min"), host, mib(latest)));
                        }
                        return;
                    }
                    "No recent memory samples"
                }
                Some(Err(_)) => "Server memory unavailable",
                None => "Loading…",
            }
        } else {
            "not connected"
        };
        // no data to draw: snow, as on a TV without a signal
        let picture = (ui.ctx().input(|i| i.time) / SNOW_FRAME.as_secs_f64()) as u64;
        for (x, y, strength) in snow_dots(picture, SNOW_DOTS) {
            let at = egui::pos2(plot.left() + x * plot.width(), plot.top() + y * plot.height());
            painter.circle_filled(at, 0.7 + 0.5 * strength, p.weak.gamma_multiply(0.2 + 0.8 * strength));
        }
        ui.ctx().request_repaint_after(SNOW_FRAME);
        if response.hovered() {
            response.tip(format!("{}\n{}", tr("Server memory · Last 30 min"), tr(status)));
        }
    }

    /// One card per server host: the proxy's own memory, and the whole service's with its agents.
    pub(super) fn server_trends(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let mut hosts: Vec<(String, Connection)> = Vec::new();
        for c in &self.state.connections {
            let host = host_of(&c.address);
            if !host.is_empty() && !hosts.iter().any(|(h, _)| *h == host) {
                hosts.push((host, c.clone()));
            }
        }
        if hosts.is_empty() {
            return;
        }
        ui.add_space(18.0);
        ui.label(RichText::new(tr("Server memory")).size(15.0).bold());
        ui.label(RichText::new(tr("What each proxy reports about its own memory and its agents, one sample every 5 minutes.")).color(p.weak));
        ui.add_space(8.0);
        // a row of its own height: a bare right-to-left layout would take all the height that is left
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            segmented(ui, p, &mut self.trend_range, &[("30m", tr("30 min")), ("1h", tr("1 hour")), ("24h", tr("24 hours"))]);
        });
        let range = range_of(&self.trend_range);
        for (host, c) in hosts {
            self.refresh_server_stats(ui.ctx(), &host, &c.id, SETTINGS_REFRESH);
            ui.add_space(10.0);
            ui.label(RichText::new(&host).size(14.0).bold());
            ui.add_space(6.0);
            match self.server_stats.get(&host).and_then(|s| s.result.as_ref()) {
                None => {
                    ui.label(RichText::new(tr("Loading…")).small().color(p.weak));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(trf("No history: {}", &[e])).small().color(p.weak));
                }
                Some(Ok(s)) if s.is_empty() => {
                    ui.label(RichText::new(tr("This proxy keeps no history on its system.")).small().color(p.weak));
                }
                Some(Ok(s)) => {
                    let proc: Vec<(u64, f64)> = s.iter().map(|r| (r[0], r[1] as f64 / 1024.0)).collect();
                    let svc: Vec<(u64, f64)> = s.iter().map(|r| (r[0], r[2] as f64)).collect();
                    let last = s.last().copied().unwrap_or_default();
                    let covered = last[0].saturating_sub(s.first().map_or(0, |r| r[0])).min(range.window);
                    chart(ui, p, range, [
                        Series { title: tr("Proxy process"), points: &proc, color: p.accent },
                        Series { title: tr("Whole service (with agents)"), points: &svc, color: p.ok },
                    ]);
                    ui.add_space(4.0);
                    ui.label(RichText::new(trf("Last {} · {} connections · {} agents running", &[&span(covered), &last[3].to_string(), &last[4].to_string()])).small().color(p.weak));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{axis, host_of, nice_top, snow_dots, SNOW_DOTS};

    #[test]
    fn snow_changes_from_picture_to_picture_and_stays_in_the_chart() {
        let (a, b) = (snow_dots(1, SNOW_DOTS), snow_dots(2, SNOW_DOTS));
        assert_eq!(a.len(), SNOW_DOTS);
        assert_eq!(a, snow_dots(1, SNOW_DOTS), "one picture is always the same");
        assert_ne!(a, b, "the next picture is another one");
        assert!(a.iter().chain(&b).all(|(x, y, s)| [x, y, s].iter().all(|v| (0.0..1.0).contains(*v))));
        // spread over the chart, not piled in one corner
        assert!(a.iter().any(|d| d.0 < 0.3) && a.iter().any(|d| d.0 > 0.7) && a.iter().any(|d| d.1 < 0.3) && a.iter().any(|d| d.1 > 0.7));
    }


    #[test]
    fn scale_marks_read_cleanly() {
        assert_eq!(axis(2.5, 10.0), "2.5 MiB");
        assert_eq!(axis(7.5, 10.0), "7.5 MiB");
        assert_eq!(axis(0.0, 10.0), "0 MiB");
        assert_eq!(axis(1500.0, 2000.0), "1500 MiB");
        assert_eq!(axis(1024.0, 4096.0), "1 GiB");
        assert_eq!(axis(1536.0, 4096.0), "1.5 GiB");
    }

    #[test]
    fn the_scale_tops_out_at_a_round_number() {
        assert_eq!(nice_top(7.0), 10.0);
        assert_eq!(nice_top(46.0), 50.0);
        assert_eq!(nice_top(51.0), 100.0);
        assert_eq!(nice_top(1202.0), 2000.0);
        assert_eq!(nice_top(0.0), 1.0);
    }

    #[test]
    fn a_server_is_known_by_its_host() {
        assert_eq!(host_of("47.84.90.121:9765"), "47.84.90.121");
        assert_eq!(host_of("ws://47.84.90.121:9765/"), "47.84.90.121");
        assert_eq!(host_of("wss://proxy.example.com/x?y=1"), "proxy.example.com");
        assert_eq!(host_of("proxy.example.com"), "proxy.example.com");
        assert_eq!(host_of("[::1]:9765"), "::1");
        assert_eq!(host_of(" "), "");
    }
}

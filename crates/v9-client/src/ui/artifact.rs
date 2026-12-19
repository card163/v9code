//! Files and pictures the agent mentions in a message: detection, fetching and the cards that show them.

use super::*;

/// The texture of a stored picture (base64), decoded once and remembered under `key`.
pub(super) fn pic_texture(ctx: &egui::Context, key: egui::Id, data: &str) -> Option<egui::TextureHandle> {
    if let Some(t) = ctx.data_mut(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    use base64::Engine;
    let t = base64::engine::general_purpose::STANDARD.decode(data).ok().and_then(|b| attach::decode_bytes(&b).ok()).map(|img| ctx.load_texture("sent-pic", img, egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

/// A file the agent produced and named in its reply: `[name](/abs/path)` or `![alt](/abs/path)`
/// pointing at a file that exists on this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub path: std::path::PathBuf,
    pub image: bool,
    /// Not on this computer: the agent's computer has it, and it is fetched when shown.
    pub remote: bool,
}

pub(super) fn ui_key(salt: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
    egui::Id::NULL.with(salt)
}

/// The kinds of file the proxy hands out (see `v9_proxy::files`).
fn fetchable_kind(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "tsv" | "txt" | "md" | "json" | "html" | "zip" | "mp3" | "wav" | "mp4" | "mov")
}

/// Where the files of the agent's computer stand: asked for, here, or not to be had.
pub(super) enum Fetch {
    Loading,
    Ready(std::path::PathBuf),
    Failed,
}

static FETCHES: std::sync::Mutex<Vec<((String, String), Fetch)>> = std::sync::Mutex::new(Vec::new());
/// Files to ask for, taken by the window on its next frame.
pub(super) static FETCH_QUEUE: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// The local copy of a file of the agent's computer, asking for it the first time:
/// `None` when it could not be had, `Some(None)` while it is on its way.
fn fetched(thread: &str, path: &std::path::Path) -> Option<Option<std::path::PathBuf>> {
    let key = (thread.to_string(), path.to_string_lossy().into_owned());
    let mut all = FETCHES.lock().unwrap();
    match all.iter().find(|(k, _)| *k == key) {
        Some((_, Fetch::Ready(p))) => Some(Some(p.clone())),
        Some((_, Fetch::Loading)) => Some(None),
        Some((_, Fetch::Failed)) => None,
        None => {
            // brought over before (an earlier run, another visit to this thread): nothing to ask for
            if let Some(copy) = crate::runtime::fetched_copy(&key.0, &key.1).filter(|c| c.is_file()) {
                all.push((key, Fetch::Ready(copy.clone())));
                return Some(Some(copy));
            }
            all.push((key.clone(), Fetch::Loading));
            FETCH_QUEUE.lock().unwrap().push(key);
            Some(None)
        }
    }
}

fn artifact_frame(p: &theme::Palette) -> egui::Frame {
    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(12).inner_margin(Margin::symmetric(10, 8))
}

fn artifact_details(ui: &mut egui::Ui, name: &str, detail: &str, p: &theme::Palette, reserved: f32) -> egui::Rect {
    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::hover());
    let icon = egui::Rect::from_min_size(row.min, egui::vec2(40.0, 40.0));
    ui.painter().rect_filled(icon, 9.0, p.bubble);
    crate::code::paint_file_icon_sized(ui.painter(), name, icon.center(), p, 34.0);
    let x = icon.right() + 10.0;
    let width = (row.right() - reserved - x).max(0.0);
    if width > 0.0 {
        let painter = ui.painter().with_clip_rect(egui::Rect::from_min_size(
            egui::pos2(x, row.top()), egui::vec2(width, row.height()),
        ));
        for (text, size, offset, color) in [(name, 14.0, -9.0, p.text), (detail, 12.0, 10.0, p.weak)] {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            let galley = painter.layout_job(job);
            let y = row.center().y + offset - galley.size().y / 2.0;
            painter.galley(egui::pos2(x, y), galley, color);
        }
    }
    row
}

/// A card for a file that is still being brought over, with a bar that runs while it does.
fn fetching_card(ui: &mut egui::Ui, path: &std::path::Path, p: &theme::Palette) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    artifact_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width().min(440.0));
        artifact_details(ui, &name, tr("Fetching from the agent\u{2026}"), p, 0.0);
        ui.add_space(6.0);
        let (track, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), egui::Sense::hover());
        ui.painter().rect_filled(track, 2.0, p.line);
        // a piece a third as long runs across and starts over
        let t = (ui.input(|i| i.time) * 0.8).fract() as f32;
        let len = track.width() / 3.0;
        let left = track.left() + (track.width() + len) * t - len;
        let piece = egui::Rect::from_min_max(egui::pos2(left.max(track.left()), track.top()), egui::pos2((left + len).min(track.right()), track.bottom()));
        if piece.width() > 0.0 {
            ui.painter().rect_filled(piece, 2.0, p.link);
        }
    });
    ui.ctx().request_repaint();
}

/// Files to open as soon as they are here (the user clicked their link before the copy arrived).
static OPEN_AFTER: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// What a click on a link does: a web address opens in the browser; a file, or a name the agent gave
/// for one, opens with the system's app, bringing it over from the agent's computer first.
pub(super) fn open_link(ctx: &egui::Context, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") {
        ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
        return;
    }
    let thread: String = ctx.data_mut(|d| d.get_temp(ui_key("cur-thread"))).unwrap_or_default();
    let root: Option<std::path::PathBuf> = ctx.data_mut(|d| d.get_temp(ui_key(("root", thread.clone()))));
    let Some(a) = artifacts(&format!("[link]({url})"), root.as_deref()).into_iter().next() else {
        if url.starts_with("file://") {
            ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
        }
        return;
    };
    if !a.remote {
        crate::code::open_external(&a.path, false);
        return;
    }
    let key = (thread, a.path.to_string_lossy().into_owned());
    let mut all = FETCHES.lock().unwrap();
    match all.iter_mut().find(|(k, _)| *k == key) {
        Some((_, Fetch::Ready(local))) => crate::code::open_external(local, false),
        None if crate::runtime::fetched_copy(&key.0, &key.1).is_some_and(|c| c.is_file()) => {
            let copy = crate::runtime::fetched_copy(&key.0, &key.1).unwrap();
            crate::code::open_external(&copy, false);
            all.push((key, Fetch::Ready(copy)));
        }
        slot => {
            // on its way, or failed and tried again
            match slot {
                Some((_, state)) => *state = Fetch::Loading,
                None => all.push((key.clone(), Fetch::Loading)),
            }
            FETCH_QUEUE.lock().unwrap().push(key.clone());
            OPEN_AFTER.lock().unwrap().push(key);
        }
    }
    ctx.request_repaint();
}

pub(super) fn fetch_done(thread: &str, path: &str, result: &Result<String, String>) {
    let key = (thread.to_string(), path.to_string());
    let state = match result {
        Ok(local) => Fetch::Ready(std::path::PathBuf::from(local)),
        Err(_) => Fetch::Failed,
    };
    let wanted = {
        let mut after = OPEN_AFTER.lock().unwrap();
        let had = after.contains(&key);
        after.retain(|k| *k != key);
        had
    };
    if let (true, Fetch::Ready(local)) = (wanted, &state) {
        crate::code::open_external(local, false);
    }
    let mut all = FETCHES.lock().unwrap();
    match all.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = state,
        None => all.push((key, state)),
    }
}

fn is_image_path(path: &std::path::Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
}

/// `%20` and friends in a `file://` address.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = if b[i] == b'%' { s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) } else { None };
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The local files linked from agent markdown, in order, each once. Addresses on the web and
/// files that are not there are left out (they stay ordinary links).
pub fn artifacts(text: &str, root: Option<&std::path::Path>) -> Vec<Artifact> {
    let mut out: Vec<Artifact> = Vec::new();
    for block in blocks(text) {
        let cells: Vec<&str> = match &block {
            Block::Para(t) | Block::Quote(t) | Block::Heading(_, t) | Block::Bullet(_, t) | Block::Numbered(_, _, t) => vec![t.as_str()],
            Block::Table(rows, _) => rows.iter().flatten().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        for cell in cells {
            for (style, text, url) in inline_ex(cell) {
                // a link, or a path written as `code` or plainly in the text
                let mut found: Vec<String> = Vec::new();
                match style {
                    Style::Link => found.push(url),
                    Style::Code => found.push(text),
                    Style::Plain => found.extend(text.split(|c: char| c.is_whitespace() || "()（）[]，。：；、,;:\"'“”‘’<>".contains(c)).filter(|w| w.starts_with('/')).map(str::to_string)),
                    _ => {}
                }
                for raw in found {
                    let raw = raw.trim();
                    if raw.starts_with("//") || raw.is_empty() {
                        continue;
                    }
                    // `sandbox:/mnt/data/a.png` and `computer://…` name a file of the agent's own sandbox: look for it by name in the project
                    let sandboxed = raw.starts_with("sandbox:") || raw.starts_with("computer:");
                    let bare = raw.strip_prefix("sandbox:").or_else(|| raw.strip_prefix("computer:")).unwrap_or(raw).trim_start_matches("//");
                    let (path, explicit) = if let Some(p) = raw.strip_prefix("file://") {
                        (std::path::PathBuf::from(percent_decode(p)), true)
                    } else if bare.starts_with('/') || bare.as_bytes().get(1) == Some(&b':') {
                        (std::path::PathBuf::from(if sandboxed { format!("/{}", bare.trim_start_matches('/')) } else { bare.to_string() }), false)
                    } else if root.is_some() && !bare.contains("://") && !bare.starts_with('#') && !bare.contains(':') && fetchable_kind(std::path::Path::new(bare)) && style != Style::Plain {
                        // written relative to the project folder
                        (root.unwrap().join(bare), true)
                    } else {
                        continue;
                    };
                    let path = if sandboxed && !path.is_file() { root.zip(path.file_name()).map(|(r, n)| r.join(n)).filter(|p| p.is_file()).unwrap_or(path) } else { path };
                    if out.iter().any(|a| a.path == path) {
                        continue;
                    }
                    if path.is_file() {
                        out.push(Artifact { image: is_image_path(&path), path, remote: false });
                    } else if !path.exists() && !explicit && fetchable_kind(&path) {
                        out.push(Artifact { image: is_image_path(&path), path, remote: true });
                    }
                }
            }
        }
    }
    out
}

/// `artifacts`, looked up on disk once per text instead of on every frame.
pub(super) fn artifacts_of(ctx: &egui::Context, text: &str, root: Option<&std::path::Path>) -> std::sync::Arc<Vec<Artifact>> {
    use std::hash::{Hash, Hasher};
    if !text.contains('/') {
        return std::sync::Arc::new(Vec::new());
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    root.hash(&mut h);
    let key = ui_key(("artifacts", h.finish()));
    if let Some(found) = ctx.data_mut(|d| d.get_temp::<std::sync::Arc<Vec<Artifact>>>(key)) {
        return found;
    }
    let found = std::sync::Arc::new(artifacts(text, root));
    ctx.data_mut(|d| d.insert_temp(key, found.clone()));
    found
}

fn artifact_texture(ctx: &egui::Context, path: &std::path::Path) -> Option<egui::TextureHandle> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    let key = ui_key(("artifact-pic", h.finish()));
    if let Some(t) = ctx.data_mut(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    let t = attach::decode_file(path).ok().map(|img| ctx.load_texture("artifact-pic", img, egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

fn file_size_text(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// A file the agent made: a picture shows large (click to enlarge), and every file gets a card with
/// its name and kind and an Open button; the arrow beside it offers showing it in the file manager.
pub(super) fn artifact_ui(ui: &mut egui::Ui, thread: &str, a: &Artifact, p: &theme::Palette, col: f32) {
    // a file of the agent's computer shows once its copy is here
    let local;
    let a = if a.remote {
        let Some(found) = fetched(thread, &a.path) else { return };
        let Some(path) = found else {
            ui.add_space(10.0);
            fetching_card(ui, &a.path, p);
            return;
        };
        local = Artifact { path, image: a.image, remote: false };
        &local
    } else {
        a
    };
    ui.add_space(10.0);
    let name = a.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if a.image {
        if let Some(tex) = artifact_texture(ui.ctx(), &a.path) {
            let open_id = ui.make_persistent_id(("artifact-open", &a.path));
            let [w, h] = tex.size();
            let scale = ((col * 0.8) / w as f32).min(360.0 / h as f32).min(1.0);
            let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * scale, h as f32 * scale)).corner_radius(12).sense(egui::Sense::click()));
            if resp.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(open_id, true));
            }
            if ui.ctx().data_mut(|d| d.get_temp::<bool>(open_id)).unwrap_or(false) && lightbox(ui.ctx(), open_id.with("box"), &tex) {
                ui.ctx().data_mut(|d| d.insert_temp(open_id, false));
            }
            ui.add_space(8.0);
        }
    }
    let ext = a.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
    let size = std::fs::metadata(&a.path).map(|m| file_size_text(m.len())).unwrap_or_default();
    let kind = if ext.is_empty() { size } else if size.is_empty() { ext } else { format!("{ext} · {size}") };
    artifact_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width().min(440.0));
        let font = egui::FontId::proportional(13.0);
        let galley = ui.painter().layout_no_wrap(tr("Open").to_string(), font, p.text);
        let word_w = galley.size().x + 20.0;
        let button_w = word_w + 28.0;
        let row = artifact_details(ui, &name, &kind, p, button_w + 10.0);
        let rect = egui::Rect::from_center_size(
            egui::pos2(row.right() - button_w / 2.0, row.center().y),
            egui::vec2(button_w, 32.0),
        );
        let word = egui::Rect::from_min_size(rect.min, egui::vec2(word_w, rect.height()));
        let arrow = egui::Rect::from_min_max(egui::pos2(rect.left() + word_w, rect.top()), rect.max);
        let word_resp = ui.interact(word, ui.make_persistent_id(("artifact-word", &a.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let arrow_resp = ui.interact(arrow, ui.make_persistent_id(("artifact-arrow", &a.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = word_resp.hovered() || arrow_resp.hovered();
        ui.painter().rect(rect, 16.0, if hot { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        ui.painter().galley(egui::pos2(word.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
        icons::paint(ui.painter(), icons::Icon::ChevronDown, egui::Rect::from_center_size(arrow.center() + egui::vec2(-2.0, 0.0), egui::vec2(14.0, 14.0)), p.weak);
        if word_resp.clicked() {
            crate::code::open_external(&a.path, false);
        }
        egui::Popup::menu(&arrow_resp).align(egui::RectAlign::BOTTOM_END).show(|ui| {
            if ui.button(tr("Open with default app")).clicked() {
                crate::code::open_external(&a.path, false);
                ui.close();
            }
            let reveal = if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Reveal in file manager" };
            if ui.button(tr(reveal)).clicked() {
                crate::code::open_external(&a.path, true);
                ui.close();
            }
        });
    });
}

/// One picture of a sent message; decoded once and kept as a texture. Click to see it larger.
pub(super) fn pic_ui(ui: &mut egui::Ui, data: &str, col: f32) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    let key = ui.make_persistent_id(("sent-pic", h.finish()));
    let tex = pic_texture(ui.ctx(), key, data);
    let Some(tex) = tex else { return };
    let open_id = key.with("open");
    let [w, h] = tex.size();
    let scale = (col * 0.5 / w as f32).min(260.0 / h as f32).min(1.0);
    let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(w as f32 * scale, h as f32 * scale)).corner_radius(10).sense(egui::Sense::click()));
    if resp.on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(open_id, true));
    }
    if ui.ctx().data_mut(|d| d.get_temp::<bool>(open_id)).unwrap_or(false) && lightbox(ui.ctx(), open_id.with("box"), &tex) {
        ui.ctx().data_mut(|d| d.insert_temp(open_id, false));
    }
}

/// A picture over the whole window on a dark veil. Click anywhere, the cross or Esc closes it;
/// returns true when it should close.
pub(super) fn lightbox(ctx: &egui::Context, id: egui::Id, tex: &egui::TextureHandle) -> bool {
    let screen = ctx.content_rect();
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (rect, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
        ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(225));
        let [w, h] = tex.size();
        let fit = ((rect.width() - 96.0) / w as f32).min((rect.height() - 96.0) / h as f32).clamp(0.05, 3.0);
        let size = egui::vec2(w as f32 * fit, h as f32 * fit);
        let img = egui::Rect::from_center_size(rect.center(), size);
        egui::Image::new(tex).fit_to_exact_size(size).corner_radius(6).paint_at(ui, img);
        let hover = resp.hover_pos();
        if hover.is_some_and(|p| img.contains(p)) {
            ctx.set_cursor_icon(egui::CursorIcon::ZoomOut);
        }
        // the cross at the top right
        let cross = egui::Rect::from_center_size(rect.right_top() + egui::vec2(-32.0, 32.0), egui::vec2(36.0, 36.0));
        let over = hover.is_some_and(|p| cross.contains(p));
        ui.painter().circle_filled(cross.center(), 18.0, Color32::from_white_alpha(if over { 70 } else { 36 }));
        let st = egui::Stroke::new(2.0, Color32::WHITE);
        for d in [egui::vec2(1.0, 1.0), egui::vec2(1.0, -1.0)] {
            ui.painter().line_segment([cross.center() - d * 6.0, cross.center() + d * 6.0], st);
        }
        if over {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            close = true;
        }
    });
    close
}

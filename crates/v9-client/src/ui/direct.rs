//! Private conversations. Platform requests carry only directory and connection setup data.
mod history;
mod link;
mod network;
use super::*;
use crate::{
    account::{api_error, request, DirectEvent, Session},
    remote::secure,
};
use history::{is_image, Attached, Blob, History, Message, Packet, MAX_FILE, MAX_FILES, MAX_TOTAL};
use link::{Change, Link};
use network::{Directory, Signal};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc,
};

#[derive(Deserialize)]
pub(super) struct Contact {
    pub id: u64,
    pub name: String,
    pub picture: Option<String>,
    #[serde(skip)]
    pub preview: String,
    #[serde(skip)]
    pub at: u64,
    #[serde(skip)]
    pub unread: usize,
}
#[derive(Default)]
pub(super) struct Direct {
    session: Option<(String, String)>,
    me: u64,
    pub contacts: Vec<Contact>,
    pub peer: Option<u64>,
    drafts: HashMap<u64, String>,
    /// Pictures and files waiting in the box, per contact.
    attach: HashMap<u64, Vec<std::path::PathBuf>>,
    history: History,
    devices: HashMap<String, (u64, [u8; 32])>,
    links: HashMap<String, Link>,
    failed: HashSet<String>,
    waiting: Vec<Signal>,
    pending: Option<mpsc::Receiver<Result<Directory, String>>>,
    refresh: bool,
    announce: bool,
    limit: usize,
    pub error: Option<String>,
    /// What it takes to leave messages for devices that are offline (set while signed in).
    mail: Option<network::Mail>,
    /// The devices that are not online, with their keys.
    offline: Vec<(u64, String, [u8; 32])>,
    /// Packets already handed to the platform for a device (`device|key`), so that each goes once.
    mailed: HashSet<String>,
    /// The messages that are with the platform, waiting for their receiver.
    queued: HashSet<String>,
    /// Handing over failed for these (the same `device|key`).
    mail_failed: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    mail_retry: Option<std::time::Instant>,
    inbox: Option<mpsc::Receiver<Result<network::Inbox, String>>>,
    fetch_inbox: bool,
    /// New messages from other people, for the window to tell the user about: (who, what it says).
    alerts: Vec<(u64, String)>,
    /// The picture of the open contact, set by the app before drawing the panel.
    pub face: Option<egui::Image<'static>>,
    /// Height of the floating message box, so that the list leaves room under it.
    box_h: f32,
}
impl Direct {
    /// The new messages of other people since last asked.
    pub(super) fn take_alerts(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.alerts)
    }
    pub fn select(&mut self, id: Option<u64>) {
        if self.peer != id {
            self.peer = id;
            self.limit = 50;
            if id.is_some() && !self.links.values().any(|l| Some(l.user) == id && l.ready()) {
                self.refresh();
            }
        }
    }
    /// Agent view of the contacts (the people one may write to).
    pub(super) fn agent_contacts(&self) -> serde_json::Value {
        serde_json::json!(self.contacts.iter().map(|c| serde_json::json!({"id": c.id, "name": c.name, "unread": c.unread, "last": c.preview, "at": c.at})).collect::<Vec<_>>())
    }
    pub(super) fn agent_read(&self, peer: u64, limit: usize) -> Result<serde_json::Value, String> {
        let c = self.contacts.iter().find(|c| c.id == peer).ok_or("no such contact: see dm_contacts")?;
        let rows = self.history.list(peer);
        let rows = &rows[rows.len().saturating_sub(limit)..];
        Ok(serde_json::json!({"peer": c.id, "name": c.name, "messages": rows.iter().map(|m| serde_json::json!({"from": if m.mine {"me"} else {"them"}, "text": m.text, "at": m.at, "delivered": m.delivered, "seen": m.seen})).collect::<Vec<_>>()}))
    }
    /// Queues a message to a contact and sends it over the direct link when there is one.
    pub(super) fn agent_send(&mut self, peer: u64, text: &str) -> Result<serde_json::Value, String> {
        if self.me == 0 {
            return Err("not signed in".into());
        }
        if !self.contacts.iter().any(|c| c.id == peer) {
            return Err("no such contact: see dm_contacts".into());
        }
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 4000 {
            return Err("\"text\" must have 1 to 4000 characters".into());
        }
        let kept = self.drafts.insert(peer, text.to_string());
        let before = self.history.list(peer).len();
        self.enqueue(peer);
        let sent = self.history.list(peer).len() > before;
        if let Some(k) = kept { self.drafts.insert(peer, k); } else { self.drafts.remove(&peer); }
        if !sent {
            return Err("the message could not be saved".into());
        }
        let linked = self.links.values().any(|l| l.user == peer && l.ready());
        Ok(serde_json::json!({"peer": peer, "direct": linked, "note": if linked { "sent over the direct link" } else { "kept on this computer; it goes out when the direct link is up" }}))
    }
    pub fn refresh(&mut self) {
        self.refresh = true;
        self.failed.clear();
    }
    fn summaries(&mut self) {
        for c in &mut self.contacts {
            let rows = self.history.list(c.id);
            c.unread = rows.iter().filter(|m| !m.mine && !m.seen).count();
            if let Some(m) = rows.last() {
                c.preview = if m.text.trim().is_empty() {
                    m.files.first().map_or(String::new(), |a| {
                        format!("{} {}", if is_image(&a.name) { "[图片]" } else { "[文件]" }, a.name)
                    })
                } else {
                    m.text.chars().take(160).collect()
                };
                if m.mine && !m.delivered {
                    c.preview.insert_str(0, "[待发送] ");
                }
                c.at = m.at;
            }
        }
    }
    fn send_to(&mut self, peer: u64, packet: &Packet) {
        for l in self
            .links
            .values_mut()
            .filter(|l| l.user == peer && l.ready())
        {
            l.send(packet);
        }
        // what a device cannot be told over a link waits for it at the platform, sealed for its key
        self.mail(peer, packet);
    }
    fn commit(&mut self, peer: u64, m: &Message, mirror: bool) -> bool {
        match self.history.merge(peer, m.clone()) {
            Err(e) => {
                self.error = Some(format!("无法保存私聊：{e}"));
                false
            }
            Ok(changed) => {
                if changed {
                    self.summaries();
                    if mirror {
                        self.send_to(
                            self.me,
                            &Packet::Copy {
                                peer,
                                message: m.clone(),
                                blobs: self.history.blobs(m),
                            },
                        );
                    }
                }
                true
            }
        }
    }
    #[allow(clippy::collapsible_match)]
    fn receive(&mut self, user: u64, packet: Packet) {
        match packet {
            Packet::Text { id, text, at, files }
                if user != self.me
                    && at <= 253_402_300_799
                    && uuid::Uuid::parse_str(&id).is_ok()
                    && (!text.trim().is_empty() || !files.is_empty())
                    && files.len() <= MAX_FILES
                    && text.chars().count() <= 4000 =>
            {
                let Ok(kept) = self.history.store(&id, &files) else { return };
                // new, not one that came again (over the link and from the platform's mailbox, or a copy of it)
                let is_new = !self.history.list(user).iter().any(|x| !x.mine && x.id == id);
                let preview = if text.trim().is_empty() {
                    kept.first().map_or(String::new(), |a| format!("{} {}", if is_image(&a.name) { "[图片]" } else { "[文件]" }, a.name))
                } else {
                    text.chars().take(120).collect()
                };
                let m = Message {
                    id,
                    mine: false,
                    text,
                    at,
                    delivered: true,
                    seen: false,
                    files: kept,
                };
                if self.commit(user, &m, true) {
                    if is_new {
                        self.alerts.push((user, preview));
                    }
                    let seen = self
                        .history
                        .list(user)
                        .iter()
                        .any(|x| !x.mine && x.id == m.id && x.seen);
                    self.send_to(user, &Packet::Receipt { id: m.id, seen });
                }
            }
            Packet::Receipt { id, seen } if user != self.me => {
                if let Some(mut m) = self
                    .history
                    .list(user)
                    .iter()
                    .find(|x| x.mine && x.id == id)
                    .cloned()
                {
                    m.delivered = true;
                    m.seen |= seen;
                    self.commit(user, &m, true);
                }
            }
            Packet::Copy { peer, mut message, blobs }
                if user == self.me
                    && message.at <= 253_402_300_799
                    && message.text.chars().count() <= 4000
                    && uuid::Uuid::parse_str(&message.id).is_ok()
                    && self.contacts.iter().any(|c| c.id == peer) =>
            {
                message.files = match self.history.store(&message.id, &blobs) {
                    Ok(kept) => kept,
                    Err(_) => return,
                };
                if self.commit(peer, &message, false)
                    && ((message.mine && !message.delivered) || (!message.mine && message.seen))
                {
                    self.send_to(peer, &message.packet(&self.history));
                }
            }
            _ => {}
        }
    }
    /// Adds pictures and files to the box, within the limits of a message.
    fn attach_paths(&mut self, peer: u64, paths: Vec<std::path::PathBuf>) {
        let list = self.attach.entry(peer).or_default();
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !meta.is_file() || list.contains(&path) {
                continue;
            }
            if meta.len() > MAX_FILE {
                self.error = Some(format!("{name} 超过 {} MB，无法发送", MAX_FILE >> 20));
                continue;
            }
            let total: u64 = list.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
            if list.len() >= MAX_FILES || total + meta.len() > MAX_TOTAL {
                self.error = Some(format!("一条消息最多 {MAX_FILES} 个文件、共 {} MB", MAX_TOTAL >> 20));
                break;
            }
            list.push(path);
        }
    }
    fn enqueue(&mut self, peer: u64) {
        let text = self.drafts.get(&peer).map_or("", |s| s.trim()).to_owned();
        let paths = self.attach.get(&peer).cloned().unwrap_or_default();
        if text.is_empty() && paths.is_empty() {
            return;
        }
        use base64::Engine;
        let mut blobs = Vec::new();
        for path in &paths {
            match std::fs::read(path) {
                Ok(bytes) => blobs.push(Blob {
                    name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
                Err(e) => {
                    self.error = Some(format!("无法读取 {}：{e}", path.display()));
                    return;
                }
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        let files = match self.history.store(&id, &blobs) {
            Ok(files) => files,
            Err(e) => {
                self.error = Some(format!("无法保存附件：{e}"));
                return;
            }
        };
        let m = Message {
            id,
            mine: true,
            text,
            at: usage::now_secs(),
            seen: false,
            delivered: false,
            files,
        };
        if self.commit(peer, &m, true) {
            self.drafts.remove(&peer);
            self.attach.remove(&peer);
            self.send_to(peer, &m.packet(&self.history));
            if !self.links.values().any(|l| l.user == peer) {
                self.refresh();
            }
        }
    }
    pub fn panel(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.peer else { return };
        let Some(contact) = self.contacts.iter().find(|c| c.id == id) else {
            return;
        };
        let connected = self.links.values().any(|l| l.user == id && l.ready());
        let connecting = self.links.values().any(|l| l.user == id);
        let status = if connected {
            "已直连 · 端到端加密"
        } else if connecting {
            "正在直连…"
        } else {
            "未直连 · 消息保留在本机待发送"
        };
        let mut retry = false;
        let mut send = false;
        let mut read = Vec::new();
        let rows: Vec<Message> = self.history.list(id).to_vec();
        let p = theme::pal(ui);
        let dot = if connected {
            p.ok
        } else if connecting {
            egui::Color32::from_rgb(214, 160, 40)
        } else {
            p.weak
        };
        let face = self.face.clone();
        let today = usage_resets::local_stamp(usage::now_secs());
        let yesterday = usage_resets::local_stamp(usage::now_secs().saturating_sub(86_400));
        let name = contact.name.clone();
        let gutter = (ui.available_width() * 0.02).clamp(8., 16.).round() as i8;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| {
                // a quiet one-line header
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.;
                            direct_avatar(ui, &name, face.as_ref(), 36.);
                            ui.label(egui::RichText::new(&name).size(15.).strong().color(p.text));
                            ui.label(egui::RichText::new(format!("#{id}")).size(11.).color(p.weak));
                            // the state of the connection is at the right end, with the way to try again beside it
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(status).size(12.).color(p.weak));
                                let (r, _) = ui.allocate_exact_size(egui::vec2(8., 14.), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, dot);
                                if !connecting {
                                    ui.add_space(6.);
                                    retry = ui.button("重新连接").clicked();
                                }
                            });
                        });
                    });
                let (line, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
                ui.painter().rect_filled(line, 0., p.line);
                let width = ui.available_width();
                let col = (width - 2. * f32::from(gutter)).clamp(200., 760.);
                let avail = ui.available_rect_before_wrap();
                // the box floats over the bottom of the conversation, which scrolls behind it
                let fade_h = self.box_h + 46.;
                {
                    let painter = ui.ctx().layer_painter(egui::LayerId::new(
                        egui::Order::Background,
                        egui::Id::NULL.with("dm_fade"),
                    ));
                    let (top, mid, bottom) =
                        (avail.bottom() - fade_h, avail.bottom() - self.box_h * 0.55, avail.bottom());
                    let mut mesh = egui::Mesh::default();
                    let clear = p.bg.gamma_multiply(0.0);
                    for (y, c) in [(top, clear), (mid, p.bg), (bottom, p.bg)] {
                        mesh.colored_vertex(egui::pos2(avail.left(), y), c);
                        mesh.colored_vertex(egui::pos2(avail.right(), y), c);
                    }
                    mesh.add_triangle(0, 1, 2);
                    mesh.add_triangle(1, 2, 3);
                    mesh.add_triangle(2, 3, 4);
                    mesh.add_triangle(3, 4, 5);
                    painter.add(egui::Shape::mesh(mesh));
                }
                let room = 24. + self.box_h;
                ui.allocate_ui_with_layout(
                    avail.size(),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(("dm-history", id))
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(width);
                                ui.vertical_centered(|ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(col, 0.),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            self.messages(
                                                ui, &name, face.as_ref(), &rows, &p,
                                                (&today, &yesterday), col, room, &mut read,
                                            );
                                        },
                                    );
                                });
                            });
                    },
                );
                let mut pick = false;
                let mut remove = None;
                let floating = egui::Area::new(egui::Id::NULL.with(("dm_float", id)))
                    .order(egui::Order::Middle)
                    .pivot(egui::Align2::LEFT_BOTTOM)
                    .fixed_pos(egui::pos2(avail.center().x - col / 2., avail.bottom() - 10.))
                    .show(ui.ctx(), |ui| {
                        ui.set_width(col);
                        let field = ui.make_persistent_id(("dm", id));
                        let focused = ui.memory(|m| m.has_focus(field));
                        let dragging = ui.input(|i| !i.raw.hovered_files.is_empty());
                        let stroke = if dragging {
                            egui::Stroke::new(2., p.accent)
                        } else {
                            egui::Stroke::new(
                                1.,
                                if focused { p.weak.gamma_multiply(0.45) } else { p.line },
                            )
                        };
                        // a screenshot or copied picture: egui reports it when the clipboard has no text
                        if focused {
                            let pasted: Vec<std::sync::Arc<egui::ColorImage>> = ui.input_mut(|i| {
                                let mut got = Vec::new();
                                i.events.retain(|e| match e {
                                    egui::Event::PasteImage(img) => {
                                        got.push(img.clone());
                                        false
                                    }
                                    _ => true,
                                });
                                got
                            });
                            let paths: Vec<_> = pasted.iter().filter_map(|img| save_pasted(img)).collect();
                            if !paths.is_empty() {
                                self.attach_paths(id, paths);
                            }
                        }
                        let files = self.attach.get(&id).cloned().unwrap_or_default();
                        egui::Frame::new()
                            .fill(p.card)
                            .stroke(stroke)
                            .corner_radius(22)
                            .inner_margin(egui::Margin { left: 12, right: 8, top: if files.is_empty() { 6 } else { 8 }, bottom: 6 })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if !files.is_empty() {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(8., 8.);
                                        for (i, f) in files.iter().enumerate() {
                                            if draft_chip(ui, &p, f, i) {
                                                remove = Some(i);
                                            }
                                        }
                                    });
                                    ui.add_space(6.);
                                }
                                let draft = self.drafts.entry(id).or_default();
                                let enabled = !draft.trim().is_empty() || !files.is_empty();
                                // Enter sends, Shift+Enter (or Ctrl/Alt+Enter) breaks the line;
                                // the Enter that confirms an input-method candidate is left alone.
                                let composing = ui.input(|i| {
                                    i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
                                });
                                let enter = focused
                                    && enabled
                                    && !composing
                                    && ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                    });
                                // one row: the + at the left, the send button at the right, the text between
                                let row_w = ui.available_width();
                                let origin = ui.cursor().min;
                                let text_rect = egui::Rect::from_min_size(
                                    origin + egui::vec2(36., 0.),
                                    egui::vec2((row_w - 72.).max(40.), 4000.),
                                );
                                let text = ui.scope_builder(
                                    egui::UiBuilder::new()
                                        .max_rect(text_rect)
                                        .layout(egui::Layout::top_down(egui::Align::Min)),
                                    |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt(("dm-draft", id))
                                            .max_height(200.)
                                            .min_scrolled_height(0.)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::TextEdit::multiline(draft)
                                                        .id(field)
                                                        .frame(egui::Frame::NONE)
                                                        .margin(egui::Margin::symmetric(4, 0))
                                                        .min_size(egui::vec2(text_rect.width(), 30.))
                                                        .align(egui::Align2::LEFT_CENTER)
                                                        .char_limit(4000)
                                                        .desired_rows(1)
                                                        .desired_width(f32::INFINITY)
                                                        .lock_focus(true)
                                                        .hint_text("发消息。Shift+Enter 换行，可拖入或粘贴图片、文件。"),
                                                )
                                            })
                                            .inner
                                    },
                                );
                                let bottom = origin.y + text.response.rect.height().max(30.);
                                let cell = |x: f32| {
                                    egui::Rect::from_min_size(
                                        egui::pos2(x, bottom - 30.),
                                        egui::vec2(30., 30.),
                                    )
                                };
                                let plus = ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(cell(origin.x)),
                                    |ui| icons::button(ui, Icon::Plus, "添加图片或文件", false, &p),
                                );
                                pick |= plus.inner.clicked();
                                let clicked = ui
                                    .scope_builder(
                                        egui::UiBuilder::new().max_rect(cell(origin.x + row_w - 30.)),
                                        |ui| direct_send_button(ui, enabled, &p),
                                    )
                                    .inner;
                                send = clicked || enter;
                                if send {
                                    text.inner.request_focus();
                                }
                            });
                    });
                if let Some(i) = remove {
                    if let Some(list) = self.attach.get_mut(&id) {
                        list.remove(i);
                    }
                }
                let dropped = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
                let mut paths: Vec<std::path::PathBuf> =
                    dropped.iter().map(|f| f.path().to_path_buf()).collect();
                if pick {
                    if let Some(chosen) = rfd::FileDialog::new().set_title("添加图片或文件").pick_files() {
                        paths.extend(chosen);
                    }
                }
                if !paths.is_empty() {
                    self.attach_paths(id, paths);
                }
                self.box_h = floating.response.rect.height() + 10.;
            });
        for mut m in read {
            m.seen = true;
            if self.commit(id, &m, true) {
                self.send_to(id, &m.packet(&self.history));
            }
        }
        if send {
            self.enqueue(id);
        }
        if retry {
            self.refresh();
        }
        if retry || send {
            ui.ctx().request_repaint();
        }
    }
}

impl Direct {
    /// The conversation as the agent's one looks: my words in a bubble at the right, theirs at the
    /// left with a face and a name, a day mark when the day changes.
    #[allow(clippy::too_many_arguments)]
    fn messages(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        face: Option<&egui::Image<'static>>,
        rows: &[Message],
        p: &theme::Palette,
        days: (&str, &str),
        col: f32,
        room: f32,
        read: &mut Vec<Message>,
    ) {
        use egui::RichText;
        ui.add_space(8.);
        if rows.len() > self.limit
            && ui.vertical_centered(|ui| ui.small_button("加载更早的消息")).inner.clicked()
        {
            self.limit += 50;
        }
        if rows.is_empty() {
            ui.add_space(ui.available_height() * 0.25);
            ui.vertical_centered(|ui| {
                direct_avatar(ui, name, face, 64.);
                ui.add_space(10.);
                ui.label(RichText::new(name).size(17.).strong().color(p.text));
                ui.add_space(4.);
                ui.label(RichText::new("还没有消息，打个招呼吧").color(p.weak));
                ui.label(
                    RichText::new("消息仅在你们两台设备之间直连传输，端到端加密")
                        .size(11.5)
                        .color(p.weak),
                );
            });
        }
        let visible = &rows[rows.len().saturating_sub(self.limit)..];
        let stamp_of = |m: &Message| usage_resets::local_stamp(m.at);
        let mut last_day = String::new();
        for (i, m) in visible.iter().enumerate() {
            let stamp = stamp_of(m);
            let day = stamp[..10].to_string();
            let new_day = day != last_day;
            if new_day {
                let label = if day == days.0[..10] {
                    "今天".to_string()
                } else if day == days.1[..10] {
                    "昨天".to_string()
                } else {
                    day.clone()
                };
                ui.add_space(6.);
                ui.vertical_centered(|ui| ui.label(RichText::new(label).small().color(p.weak)));
                ui.add_space(8.);
                last_day = day;
            }
            // a run of messages from one sender within a minute shares one face and one time
            let same = |o: &Message| o.mine == m.mine && stamp_of(o)[..16] == stamp[..16];
            let last = visible.get(i + 1).is_none_or(|n| !same(n) || usage_resets::local_stamp(n.at)[..10] != stamp[..10]);
            let mark = if !m.mine {
                None
            } else if m.seen {
                Some(Mark::Read)
            } else if m.delivered {
                Some(Mark::Delivered)
            } else if self.queued.contains(&m.id) {
                Some(Mark::Queued)
            } else {
                Some(Mark::Pending)
            };
            let paths: Vec<std::path::PathBuf> = m
                .files
                .iter()
                .enumerate()
                .map(|(i, a)| self.history.file_path(&m.id, i, &a.name))
                .collect();
            let clock = stamp[11..].to_string();
            // dark theme: the other person's words on dark grey, mine on blue, both in white
            let dark = ui.visuals().dark_mode;
            let (mine_fill, mine_ink, mine_stamp) = if dark {
                (egui::Color32::from_rgb(5, 98, 205), egui::Color32::WHITE, egui::Color32::from_rgb(205, 222, 242))
            } else {
                (p.bubble, p.text, p.weak)
            };
            let (their_fill, their_ink, their_stamp) = if dark {
                (egui::Color32::from_rgb(44, 44, 46), egui::Color32::from_rgb(240, 240, 240), egui::Color32::from_rgb(150, 165, 185))
            } else {
                (p.side, p.text, p.weak)
            };
            // the corner beside the face (or at the edge, for mine) of the last bubble of a run is the small one
            let tail = |mine: bool| {
                let r: u8 = 18;
                let t: u8 = if last { 4 } else { r };
                if mine { egui::CornerRadius { nw: r, ne: r, sw: r, se: t } } else { egui::CornerRadius { nw: r, ne: r, sw: t, se: r } }
            };
            let row = if m.mine {
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for (i, a) in m.files.iter().enumerate() {
                        attachment(ui, p, &paths[i], a, col);
                        ui.add_space(4.);
                    }
                    ui.scope(|ui| {
                        ui.set_max_width((col * 0.82).max(80.));
                        if m.text.trim().is_empty() {
                            meta_line(ui, &m.id, &clock, mine_stamp, mark);
                        } else {
                            bubble(ui, &m.id, &m.text, mine_fill, mine_ink, &clock, mine_stamp, mark, tail(true));
                        }
                    });
                })
            } else {
                // the other person's words, at the left: no face and no name, the conversation is with them
                ui.vertical(|ui| {
                    for (i, a) in m.files.iter().enumerate() {
                        attachment(ui, p, &paths[i], a, col);
                        ui.add_space(4.);
                    }
                    ui.scope(|ui| {
                        ui.set_max_width((col * 0.82).max(80.));
                        if m.text.trim().is_empty() {
                            meta_line(ui, &m.id, &clock, their_stamp, None);
                        } else {
                            bubble(ui, &m.id, &m.text, their_fill, their_ink, &clock, their_stamp, None, tail(false));
                        }
                    });
                })
            };
            ui.add_space(if last { 8. } else { 4. });
            if !m.mine && !m.seen && ui.is_rect_visible(row.response.rect) && ui.input(|i| i.focused) {
                read.push(m.clone());
            }
        }
        // room for the floating box
        ui.add_space(room);
    }
}

/// How far a message of mine has got.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    /// Not sent anywhere yet.
    Pending,
    /// With the platform, waiting for the other person to come online.
    Queued,
    /// Arrived on the other person's device.
    Delivered,
    /// Read: the mark is bright.
    Read,
}

impl Mark {
    fn tip(self) -> &'static str {
        match self {
            Mark::Pending => "待发送",
            Mark::Queued => "已发送，待对方上线",
            Mark::Delivered => "已送达",
            Mark::Read => "已读",
        }
    }
}

/// Room kept at the right end of a line for the mark of a message.
const TICKS_W: f32 = 19.0;
/// The size of the time in a bubble.
const CLOCK_SIZE: f32 = 12.5;

/// The mark of a message of mine: a small circle with a tick in it. Grey until the other person has read it, then
/// bright (fainter still while it has not left, or not arrived).
fn paint_ticks(ui: &mut egui::Ui, salt: &str, right: f32, cy: f32, mark: Mark, ink: egui::Color32) {
    let colour = match mark {
        Mark::Read => ink,
        Mark::Delivered => ink.gamma_multiply(0.55),
        Mark::Queued | Mark::Pending => ink.gamma_multiply(0.38),
    };
    let radius = 6.5;
    let centre = egui::pos2(right - radius, cy);
    let stroke = egui::Stroke::new(1.25, colour);
    ui.painter().circle_stroke(centre, radius - 0.6, stroke);
    let points = vec![centre + egui::vec2(-2.7, 0.2), centre + egui::vec2(-0.8, 2.2), centre + egui::vec2(2.9, -2.2)];
    ui.painter().add(egui::Shape::line(points, egui::Stroke::new(1.35, colour)));
    let area = egui::Rect::from_center_size(centre, egui::vec2(radius * 2.0 + 4.0, radius * 2.0 + 4.0));
    ui.interact(area, ui.make_persistent_id(("dm-ticks", salt)), egui::Sense::hover()).tip(mark.tip());
}

/// A message as a bubble, as wide as its words need: the time (with the ticks, for mine) at the end of the last
/// line, or under it when that line is full.
#[allow(clippy::too_many_arguments)]
fn bubble(ui: &mut egui::Ui, salt: &str, text: &str, fill: egui::Color32, ink: egui::Color32, clock: &str, clock_ink: egui::Color32, mark: Option<Mark>, radius: egui::CornerRadius) {
    use egui::text::{LayoutJob, TextFormat};
    const MARGIN: egui::Margin = egui::Margin { left: 13, right: 12, top: 7, bottom: 7 };
    let side = f32::from(MARGIN.left) + f32::from(MARGIN.right);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::FontId::proportional(CLOCK_SIZE);
    let clock_w = ui.painter().layout_no_wrap(clock.to_string(), small.clone(), clock_ink).size().x;
    let room = clock_w + 12.0 + if mark.is_some() { TICKS_W } else { 0.0 };
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: body, color: ink, line_height: Some(21.0), ..Default::default() });
    // how the text falls in the room there is, and whether the time fits after its last line
    let room_for_text = (ui.available_width() - side).max(60.0);
    let mut measured = job.clone();
    measured.wrap.max_width = room_for_text;
    let galley = ui.painter().layout_job(measured);
    let last = galley.rows.last().map_or(0.0, |r| r.rect().right());
    let fits = last + room <= room_for_text;
    // the width of what is inside the bubble: exactly what is needed (a pixel over, so that the text never wraps again)
    let inner = (if fits { galley.size().x.max(last + room) } else { galley.size().x }).ceil() + 1.0;
    // the bubble is put where its column says (at the right, for mine) and is only as wide as that
    ui.allocate_ui_with_layout(egui::vec2(inner + side, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        egui::Frame::new().fill(fill).corner_radius(radius).inner_margin(MARGIN).show(ui, |ui| {
            ui.set_width(inner);
            let label = ui.add(egui::Label::new(job).selectable(true));
            let right = label.rect.left() + inner;
            let line = if fits { label.rect.bottom() - 9.5 } else { label.rect.bottom() + 8.5 };
            if !fits {
                ui.add_space(16.0);
            }
            let ticks = if mark.is_some() { TICKS_W } else { 0.0 };
            ui.painter().text(egui::pos2(right - ticks, line), egui::Align2::RIGHT_CENTER, clock, small, clock_ink);
            if let Some(mark) = mark {
                paint_ticks(ui, salt, right, line, mark, clock_ink);
            }
        });
    });
}

/// The time (and ticks) of a message that has no words, under its pictures or files.
fn meta_line(ui: &mut egui::Ui, salt: &str, clock: &str, ink: egui::Color32, mark: Option<Mark>) {
    let small = egui::FontId::proportional(CLOCK_SIZE);
    let galley = ui.painter().layout_no_wrap(clock.to_string(), small, ink);
    let ticks = if mark.is_some() { TICKS_W } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + ticks + 2.0, 14.0), egui::Sense::hover());
    ui.painter().galley(egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0), galley, ink);
    if let Some(mark) = mark {
        paint_ticks(ui, salt, rect.right() - 2.0, rect.center().y, mark, ink);
    }
}

/// A pasted picture, kept as a PNG file in the temporary folder so that it goes like any file.
fn save_pasted(img: &egui::ColorImage) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("v9-chat-paste").join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("screenshot-{}.png", usage::now_secs()));
    let raw: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, raw)?
        .save_with_format(&path, image::ImageFormat::Png)
        .ok()?;
    Some(path)
}

/// A picture (a thumbnail that opens in the viewer) or a file card (which opens its file).
fn attachment(ui: &mut egui::Ui, p: &theme::Palette, path: &std::path::Path, a: &Attached, col: f32) {
    if is_image(&a.name) {
        if let Some(tex) = super::artifact::artifact_texture(ui.ctx(), path) {
            let size = tex.size_vec2();
            let max = (col * 0.5).clamp(120., 320.);
            let scale = (max / size.x).min(max / size.y).min(1.);
            let r = ui
                .add(
                    egui::Image::new((tex.id(), size * scale))
                        .corner_radius(12)
                        .sense(egui::Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.clicked() {
                crate::code::open_external(path, false);
            }
            return;
        }
    }
    let ext = std::path::Path::new(&a.name)
        .extension()
        .map(|e| e.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    let size = super::artifact::file_size_text(a.size);
    let sub = if ext.is_empty() { size } else { format!("{ext} · {size}") };
    super::composer::attachment_card(ui, p, path, &sub, None);
}

/// A chip for a picture or file waiting in the box, with its remove button. True when removed.
fn draft_chip(ui: &mut egui::Ui, p: &theme::Palette, path: &std::path::Path, i: usize) -> bool {
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !is_image(&name) {
        let ext = path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
        let size = super::artifact::file_size_text(size);
        let sub = if ext.is_empty() { size } else { format!("{ext} · {size}") };
        return super::composer::attachment_card(ui, p, path, &sub, Some(("dm-close", i)));
    }
    let (rect, _) = ui.allocate_exact_size(egui::vec2(62., 62.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 12, p.bubble);
    if let Some(tex) = super::artifact::artifact_texture(ui.ctx(), path) {
        let s = tex.size_vec2();
        let k = (rect.width() / s.x).max(rect.height() / s.y);
        let uv = egui::Rect::from_center_size(
            egui::pos2(0.5, 0.5),
            egui::vec2(rect.width() / (s.x * k), rect.height() / (s.y * k)),
        );
        egui::Image::new((tex.id(), rect.size())).uv(uv).corner_radius(12).paint_at(ui, rect);
    }
    let center = egui::pos2(rect.right() - 2., rect.top() + 2.);
    let close_rect = egui::Rect::from_center_size(center, egui::vec2(24., 24.));
    let close = ui
        .interact(close_rect, ui.make_persistent_id(("dm-close", i)), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.painter().circle(center, 11., if close.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1., p.line));
    let st = egui::Stroke::new(1.4, p.text);
    for d in [egui::vec2(1., 1.), egui::vec2(1., -1.)] {
        ui.painter().line_segment([center - d * 4., center + d * 4.], st);
    }
    close.clicked()
}

/// The send button of the agent conversation: a rounded square with the return mark.
fn direct_send_button(ui: &mut egui::Ui, can: bool, p: &theme::Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(30., 30.), egui::Sense::click());
    let resp = resp
        .on_hover_cursor(if can { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default })
        .tip("发送（Enter）");
    let c = rect.center();
    let fill = if can { p.accent } else { p.bubble };
    let fill = if resp.hovered() && can { fill.gamma_multiply(0.85) } else { fill };
    ui.painter().rect_filled(rect, 10., fill);
    let st = egui::Stroke::new(1.8, if can { egui::Color32::WHITE } else { p.weak });
    let line = |a: egui::Vec2, b: egui::Vec2| ui.painter().line_segment([c + a, c + b], st);
    line(egui::vec2(5.5, -6.), egui::vec2(5.5, 1.));
    line(egui::vec2(5.5, 1.), egui::vec2(-6., 1.));
    line(egui::vec2(-6., 1.), egui::vec2(-2., -3.));
    line(egui::vec2(-6., 1.), egui::vec2(-2., 5.));
    can && resp.clicked()
}

/// A rounded avatar: the contact's picture, else the first letter of the name on a blue tile.
fn direct_avatar(ui: &mut egui::Ui, name: &str, face: Option<&egui::Image<'static>>, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    if let Some(image) = face {
        image.clone().corner_radius(size / 2.).paint_at(ui, rect);
    } else {
        super::widgets::letter_face(ui.painter(), rect, name);
    }
}

#[cfg(test)]
mod tests;

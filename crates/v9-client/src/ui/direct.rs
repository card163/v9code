//! Private conversations. Platform requests carry only directory and connection setup data.
mod history;
mod link;
mod network;
mod emoji;
mod menu;
use super::*;
use crate::{
    account::{api_error, request, DirectEvent, Session},
    remote::secure,
};
use history::{is_image, Attached, Blob, History, Message, Op, Packet, Quote, MAX_FILE, MAX_FILES, MAX_TOTAL};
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
    /// The user's remarks of the contacts (address book); shown instead of the contact's own name.
    pub remarks: HashMap<u64, String>,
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
    /// The box is to take the keys (after a click on reply or edit in the menu).
    focus_box: bool,
    /// The message the next one answers, and in which conversation.
    replying: Option<(u64, Quote)>,
    /// The message of mine whose words are being changed in the box: (conversation, id).
    editing: Option<(u64, String)>,
    /// The menu of a message that is open.
    menu: Option<menu::Open>,
    /// Choosing messages (to copy or delete): the ones chosen so far, by id.
    chosen: Option<HashSet<String>>,
    /// A message the list is to scroll to (the pinned one that was clicked).
    scroll_to: Option<String>,
    /// New messages from other people, for the window to tell the user about: (who, what it says).
    alerts: Vec<(u64, String)>,
    /// The picture of the open contact, set by the app before drawing the panel.
    pub face: Option<egui::Image<'static>>,
    /// This user's own picture and name (shown with their emoji answers).
    pub own_face: Option<egui::Image<'static>>,
    pub own_name: String,
    /// Height of the floating message box, so that the list leaves room under it.
    box_h: f32,
}
impl Direct {
    /// An answer typed into a notification: what they wrote to this person is read now, and the answer is sent.
    pub(super) fn reply(&mut self, peer: u64, text: &str) {
        let unseen: Vec<Message> = self.history.list(peer).iter().filter(|m| !m.mine && !m.seen).cloned().collect();
        for mut m in unseen {
            m.seen = true;
            if self.commit(peer, &m, true) {
                let packet = m.packet(&self.history);
                self.send_to(peer, &packet);
            }
        }
        if let Err(e) = self.agent_send(peer, text) {
            self.error = Some(e);
        }
    }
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
    /// The last messages with a person, oldest first: (mine, text).
    pub(super) fn tail(&self, peer: u64, n: usize) -> Vec<(bool, String)> {
        let rows = self.history.list(peer);
        rows[rows.len().saturating_sub(n)..].iter().map(|m| (m.mine, m.text.clone())).collect()
    }
    /// Puts a suggested answer in the box of a person, for the user to read and send. What the user has
    /// started to write stays; the suggestion follows it.
    pub(super) fn agent_draft(&mut self, peer: u64, text: &str) -> Result<serde_json::Value, String> {
        if !self.contacts.iter().any(|c| c.id == peer) {
            return Err("no such contact: see dm_contacts".into());
        }
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 4000 {
            return Err("\"text\" must have 1 to 4000 characters".into());
        }
        let d = self.drafts.entry(peer).or_default();
        if !d.trim().is_empty() {
            d.push('\n');
        } else {
            d.clear();
        }
        d.push_str(text);
        Ok(serde_json::json!({"peer": peer, "note": "left in the message box: the user decides whether to send it"}))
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
            c.unread = rows.iter().filter(|m| !m.mine && !m.seen && !m.deleted).count();
            if let Some(m) = rows.iter().rev().find(|m| !m.deleted) {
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
            Packet::Text { id, text, at, files, reply }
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
                    // what it answers, as the sender saw it: mine and theirs are the other way round here
                    reply: reply.map(|q| Quote { text: q.text.chars().take(200).collect(), mine: !q.mine, ..q }),
                    ..Default::default()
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
            // a change the other person made (a message they took back only for themselves is not theirs to send)
            Packet::Op(op) if user != self.me && !matches!(op, Op::Delete { all: false, .. }) => self.changed(user, &op, false),
            // a change made on another device of this user
            Packet::Mirror { peer, op } if user == self.me && self.contacts.iter().any(|c| c.id == peer) => self.changed(peer, &op, true),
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
    /// The menu of a message, while one is open: draws it and does what was picked.
    fn menu_step(&mut self, ctx: &egui::Context, peer: u64) {
        let Some(open) = &self.menu else { return };
        let Some(message) = self.history.list(peer).iter().find(|m| m.id == open.id && !m.deleted).cloned() else {
            self.menu = None;
            return;
        };
        let people: Vec<(u64, String)> = self.contacts.iter().filter(|c| c.id != peer).map(|c| (c.id, self.remarks.get(&c.id).filter(|r| !r.is_empty()).cloned().unwrap_or_else(|| c.name.clone()))).collect();
        let Some(pick) = menu::show(ctx, &mut self.menu, &message, &people) else { return };
        let at = usage::now_millis();
        let id = message.id.clone();
        match pick {
            menu::Pick::React(emoji) => self.change(peer, Op::React { id, emoji, at }),
            menu::Pick::Reply => {
                self.replying = Some((peer, Quote { id, text: Self::gist(&message), mine: message.mine }));
                self.editing = None;
                self.focus_box = true;
            }
            menu::Pick::Copy => ctx.copy_text(message.text.clone()),
            menu::Pick::Edit => {
                self.drafts.insert(peer, message.text.clone());
                self.editing = Some((peer, id));
                self.replying = None;
                self.focus_box = true;
            }
            menu::Pick::Pin(on) => self.change(peer, Op::Pin { id, on, at }),
            menu::Pick::Forward(to) => self.forward(to, &message),
            menu::Pick::Choose => self.chosen = Some(std::iter::once(id).collect()),
            menu::Pick::Delete => self.change(peer, Op::Delete { id, all: message.mine, at }),
        }
        ctx.request_repaint();
    }

    /// A change of a message came in (or was made here): keeps it, and the list of conversations up to date.
    fn changed(&mut self, peer: u64, op: &Op, by_me: bool) {
        match self.history.apply(peer, op, by_me) {
            Ok(true) => self.summaries(),
            Ok(false) => {}
            Err(e) => self.error = Some(format!("无法保存私聊：{e}")),
        }
    }

    /// Changes a message of this conversation: here, for the other person (unless it is only this side that forgets a
    /// message) and for the other devices of this user.
    fn change(&mut self, peer: u64, op: Op) {
        let by_me = true;
        match self.history.apply(peer, &op, by_me) {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                self.error = Some(format!("无法保存私聊：{e}"));
                return;
            }
        }
        self.summaries();
        if !matches!(op, Op::Delete { all: false, .. }) {
            self.send_to(peer, &Packet::Op(op.clone()));
        }
        self.send_to(self.me, &Packet::Mirror { peer, op });
    }

    /// Sends a new message: kept here, over the link when there is one, at the platform's mailbox when there is none.
    fn post(&mut self, peer: u64, text: String, blobs: Vec<Blob>, reply: Option<Quote>) -> bool {
        let id = uuid::Uuid::new_v4().to_string();
        let files = match self.history.store(&id, &blobs) {
            Ok(files) => files,
            Err(e) => {
                self.error = Some(format!("无法保存附件：{e}"));
                return false;
            }
        };
        let m = Message {
            id,
            mine: true,
            text,
            at: usage::now_secs(),
            files,
            reply,
            ..Default::default()
        };
        if !self.commit(peer, &m, true) {
            return false;
        }
        self.send_to(peer, &m.packet(&self.history));
        if !self.links.values().any(|l| l.user == peer) {
            self.refresh();
        }
        true
    }

    /// Sends a message of the conversation on to another person: its words and its files, as a new message.
    fn forward(&mut self, to: u64, m: &Message) {
        let blobs = self.history.blobs(m);
        self.post(to, m.text.clone(), blobs, None);
    }

    /// What the message is, in a few words (for a quote, or for the bar of the pinned one).
    fn gist(m: &Message) -> String {
        if m.text.trim().is_empty() {
            m.files.first().map_or(String::new(), |a| format!("{} {}", if is_image(&a.name) { "[图片]" } else { "[文件]" }, a.name))
        } else {
            m.text.chars().take(120).collect()
        }
    }

    fn enqueue(&mut self, peer: u64) {
        let text = self.drafts.get(&peer).map_or("", |s| s.trim()).to_owned();
        // the words of a message of mine are being changed: the box holds the new ones
        if let Some((p, id)) = self.editing.clone().filter(|(p, _)| *p == peer) {
            self.editing = None;
            self.drafts.remove(&peer);
            if !text.is_empty() {
                let old = self.history.list(p).iter().find(|m| m.id == id).map(|m| m.text.clone());
                if old.as_deref() != Some(text.as_str()) {
                    let at = usage::now_millis();
                    self.change(p, Op::Edit { id, text, at });
                }
            }
            return;
        }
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
        let reply = self.replying.take().filter(|(p, _)| *p == peer).map(|(_, q)| q);
        if self.post(peer, text, blobs, reply) {
            self.drafts.remove(&peer);
            self.attach.remove(&peer);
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
        let mut unpin: Option<String> = None;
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
        let name = self.remarks.get(&contact.id).filter(|r| !r.is_empty()).cloned().unwrap_or_else(|| contact.name.clone());
        let gutter = (ui.available_width() * 0.02).clamp(8., 16.).round() as i8;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| {
                // a quiet one-line header
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.;
                            // the row is as tall as the face, whatever sits in it
                            ui.spacing_mut().interact_size.y = 28.;
                            // 28 + 2 * 8 = 44: the height of the bar above
                            direct_avatar(ui, &name, face.as_ref(), 28.);
                            ui.label(egui::RichText::new(&name).size(15.).strong().color(p.text));
                            ui.label(egui::RichText::new(format!("#{id}")).size(11.).color(p.weak));
                            // the state of the connection is at the right end, with the way to try again beside it
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(status).size(12.).color(p.weak));
                                let (r, _) = ui.allocate_exact_size(egui::vec2(8., 14.), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, dot);
                                if !connecting {
                                    ui.add_space(6.);
                                    // roomy enough that the words do not touch the edge of the button, yet low enough for the bar
                                    ui.spacing_mut().button_padding = egui::vec2(10., 3.);
                                    retry = ui.add(egui::Button::new(egui::RichText::new("重新连接").size(12.))).clicked();
                                }
                            });
                        });
                    });
                let (line, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
                ui.painter().rect_filled(line, 0., p.line);
                // the message that is kept on top: a click goes to it, the cross lets it go
                if let Some(m) = rows.iter().rev().find(|m| m.pinned && !m.deleted) {
                    let (bar, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 38.), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(bar, 0., p.bubble.gamma_multiply(0.4));
                    }
                    icons::paint_scaled(ui.painter(), Icon::Pin, egui::pos2(bar.left() + 28., bar.center().y), p.accent, 0.9);
                    ui.painter().text(egui::pos2(bar.left() + 48., bar.center().y), egui::Align2::LEFT_CENTER, "置顶消息", egui::FontId::proportional(12.5), p.accent);
                    let mut job = egui::text::LayoutJob::simple_singleline(Self::gist(m), egui::FontId::proportional(13.5), p.text);
                    job.wrap = egui::text::TextWrapping::truncate_at_width((bar.width() - 190.).max(40.));
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(egui::pos2(bar.left() + 116., bar.center().y - galley.size().y / 2.), galley, p.text);
                    let cross = egui::Rect::from_center_size(egui::pos2(bar.right() - 24., bar.center().y), egui::vec2(22., 22.));
                    let cross_resp = ui.interact(cross, ui.make_persistent_id(("dm-unpin", &m.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().circle(cross.center(), 9.5, if cross_resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1., p.line));
                    for d in [egui::vec2(1., 1.), egui::vec2(1., -1.)] {
                        ui.painter().line_segment([cross.center() - d * 3.5, cross.center() + d * 3.5], egui::Stroke::new(1.3, p.text));
                    }
                    if cross_resp.clicked() {
                        unpin = Some(m.id.clone());
                    } else if resp.clicked() {
                        self.scroll_to = Some(m.id.clone());
                    }
                    let (sep, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
                    ui.painter().rect_filled(sep, 0., p.line);
                }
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
                let want_focus = std::mem::take(&mut self.focus_box);
                let mut cancel_context = false;
                // 0: nothing, 1: copy, 2: delete, 3: leave choosing
                let mut chose = 0u8;
                let chosen_count = self.chosen.as_ref().map_or(0, |set| set.len());
                let in_reply = self.replying.clone().filter(|(peer, _)| *peer == id).map(|(_, q)| q);
                let in_edit = self.editing.as_ref().is_some_and(|(peer, _)| *peer == id);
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
                        // choosing messages: what can be done with them, in place of the box
                        if self.chosen.is_some() {
                            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1., p.line)).corner_radius(22).inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(format!("已选择 {chosen_count} 条")).color(p.text));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.button("取消").clicked() {
                                            chose = 3;
                                        }
                                        if ui.add_enabled(chosen_count > 0, egui::Button::new(egui::RichText::new("删除").color(egui::Color32::from_rgb(230, 55, 45)))).clicked() {
                                            chose = 2;
                                        }
                                        if ui.add_enabled(chosen_count > 0, egui::Button::new("复制")).clicked() {
                                            chose = 1;
                                        }
                                    });
                                });
                            });
                            return;
                        }
                        // what the next message answers, or the words that are being changed
                        if in_reply.is_some() || in_edit {
                            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1., p.line)).corner_radius(14).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    icons::paint_scaled(ui.painter(), if in_edit { Icon::Edit } else { Icon::Undo }, ui.cursor().min + egui::vec2(9., 11.), p.accent, 0.9);
                                    ui.add_space(24.);
                                    ui.vertical(|ui| {
                                        let who = match &in_reply {
                                            Some(q) if q.mine => "回复 我".to_string(),
                                            Some(_) => format!("回复 {name}"),
                                            None => "编辑消息".to_string(),
                                        };
                                        ui.label(egui::RichText::new(who).size(12.5).color(p.accent));
                                        if let Some(q) = &in_reply {
                                            ui.add(egui::Label::new(egui::RichText::new(&q.text).size(13.).color(p.weak)).truncate());
                                        }
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if widgets::circle_close(ui, &p).clicked() {
                                            cancel_context = true;
                                        }
                                    });
                                });
                            });
                            ui.add_space(6.);
                            if focused && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                cancel_context = true;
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
                                                        .hint_text(if in_edit { "修改消息，Enter 保存" } else { "发消息。Shift+Enter 换行，可拖入或粘贴图片、文件。" }),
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
                                if send || want_focus {
                                    text.inner.request_focus();
                                }
                            });
                    });
                if let Some(i) = remove {
                    if let Some(list) = self.attach.get_mut(&id) {
                        list.remove(i);
                    }
                }
                if cancel_context {
                    if in_edit {
                        self.drafts.remove(&id);
                    }
                    self.editing = None;
                    self.replying = None;
                }
                // what was done with the messages that were chosen
                match chose {
                    1 => {
                        let set = self.chosen.take().unwrap_or_default();
                        let text: Vec<&str> = rows.iter().filter(|m| set.contains(&m.id) && !m.deleted).map(|m| m.text.as_str()).collect();
                        ui.ctx().copy_text(text.join("\n"));
                    }
                    2 => {
                        let set = self.chosen.take().unwrap_or_default();
                        let doomed: Vec<(String, bool)> = rows.iter().filter(|m| set.contains(&m.id)).map(|m| (m.id.clone(), m.mine)).collect();
                        for (mid, mine) in doomed {
                            self.change(id, Op::Delete { id: mid, all: mine, at: usage::now_millis() });
                        }
                    }
                    3 => self.chosen = None,
                    _ => {}
                }
                if let Some(pinned) = unpin {
                    self.change(id, Op::Pin { id: pinned, on: false, at: usage::now_millis() });
                }
                self.menu_step(ui.ctx(), id);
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
        // what was taken back is not shown
        let shown: Vec<&Message> = rows[rows.len().saturating_sub(self.limit)..].iter().filter(|m| !m.deleted).collect();
        let choosing = self.chosen.is_some();
        // while choosing, the circles take some room at the left
        let col = if choosing { col - 34. } else { col };
        let press = ui.input(|i| i.pointer.secondary_pressed().then(|| i.pointer.interact_pos()).flatten());
        let (mut open_menu, mut react, mut toggle) = (None, None, None);
        let stamp_of = |m: &Message| usage_resets::local_stamp(m.at);
        let mut last_day = String::new();
        for (i, m) in shown.iter().enumerate() {
            let m: &Message = m;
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
            let last = shown.get(i + 1).is_none_or(|n| !same(n) || usage_resets::local_stamp(n.at)[..10] != stamp[..10]);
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
            let clock = if m.edited > 0 { format!("已编辑 {}", &stamp[11..]) } else { stamp[11..].to_string() };
            let quote = m.reply.as_ref().map(|q| (if q.mine { "我".to_string() } else { name.to_string() }, q.text.clone()));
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
            if self.scroll_to.as_deref() == Some(m.id.as_str()) {
                ui.scroll_to_cursor(Some(egui::Align::Center));
                self.scroll_to = None;
            }
            // what each answered it with: one pill per emoji, with the small faces of those who gave it
            let mut pills: Vec<Pill> = Vec::new();
            for r in &m.reactions {
                let who = if r.mine { (self.own_name.clone(), self.own_face.clone()) } else { (name.to_string(), face.cloned()) };
                match pills.iter_mut().find(|p| p.emoji == r.emoji) {
                    Some(p) => {
                        p.faces.push(who);
                        p.mine |= r.mine;
                    }
                    None => pills.push(Pill { emoji: r.emoji.clone(), faces: vec![who], mine: r.mine }),
                }
            }
            let in_bubble = !m.text.trim().is_empty();
            let mut pill_click: Option<(String, bool)> = None;
            let mut content = |ui: &mut egui::Ui| -> egui::InnerResponse<()> {
                if m.mine {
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
                                let accent = if dark { egui::Color32::WHITE } else { p.accent };
                                if let Some(c) = bubble(ui, &m.id, &m.text, mine_fill, mine_ink, &clock, mine_stamp, mark, tail(true), quote.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), accent, &pills) {
                                    pill_click = Some(c);
                                }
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
                                if let Some(c) = bubble(ui, &m.id, &m.text, their_fill, their_ink, &clock, their_stamp, None, tail(false), quote.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), p.accent, &pills) {
                                    pill_click = Some(c);
                                }
                            }
                        });
                    })
                }
            };
            let picked = self.chosen.as_ref().is_some_and(|set| set.contains(&m.id));
            let row = if choosing {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    let (circle, _) = ui.allocate_exact_size(egui::vec2(26., 26.), egui::Sense::hover());
                    let centre = egui::pos2(circle.center().x, circle.top() + 14.);
                    if picked {
                        ui.painter().circle_filled(centre, 10., p.accent);
                        icons::paint_scaled(ui.painter(), Icon::Check, centre, egui::Color32::WHITE, 0.8);
                    } else {
                        ui.painter().circle_stroke(centre, 10., egui::Stroke::new(1.5, p.weak));
                    }
                    ui.vertical(|ui| content(ui)).inner
                })
                .inner
            } else {
                content(ui)
            };
            if choosing {
                let r = row.response.rect;
                let band = egui::Rect::from_min_max(egui::pos2(ui.max_rect().left(), r.top() - 2.), egui::pos2(ui.max_rect().right(), r.bottom() + 2.));
                if picked {
                    ui.painter().rect_filled(band, 10., p.accent.gamma_multiply(0.12));
                }
                if ui.interact(band, ui.make_persistent_id(("dm-pick", &m.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    toggle = Some(m.id.clone());
                }
            } else if let Some(at) = press.filter(|at| row.response.rect.contains(*at)) {
                open_menu = Some((m.id.clone(), at));
            }
            if let Some((emoji, mine_active)) = pill_click.take() {
                react = Some((m.id.clone(), if mine_active { None } else { Some(emoji) }));
            }
            // what each answered it with, under it (a message that is only a picture or a file has no bubble to hold them)
            if !m.reactions.is_empty() && !in_bubble {
                let mut groups: Vec<(String, usize, bool)> = Vec::new();
                for r in &m.reactions {
                    match groups.iter_mut().find(|g| g.0 == r.emoji) {
                        Some(g) => {
                            g.1 += 1;
                            g.2 |= r.mine;
                        }
                        None => groups.push((r.emoji.clone(), 1, r.mine)),
                    }
                }
                let pills = |ui: &mut egui::Ui| {
                    ui.spacing_mut().item_spacing.x = 6.;
                    for (emoji, n, mine_r) in &groups {
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(if *n > 1 { 44. } else { 34. }, 22.), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let (fill, line) = if *mine_r { (p.accent.gamma_multiply(0.3), p.accent) } else { (p.bubble, p.line) };
                        ui.painter().rect(rect, 12., fill, egui::Stroke::new(1., line), egui::StrokeKind::Inside);
                        emoji::paint(ui, emoji, egui::Rect::from_center_size(egui::pos2(rect.left() + 14., rect.center().y), egui::Vec2::splat(15.)));
                        if *n > 1 {
                            ui.painter().text(egui::pos2(rect.left() + 25., rect.center().y), egui::Align2::LEFT_CENTER, n.to_string(), egui::FontId::proportional(12.), p.text);
                        }
                        if resp.clicked() {
                            react = Some((m.id.clone(), if *mine_r { None } else { Some(emoji.clone()) }));
                        }
                    }
                };
                ui.add_space(3.);
                if m.mine {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), pills);
                } else {
                    ui.horizontal(pills);
                }
            }
            ui.add_space(if last { 8. } else { 4. });
            if !m.mine && !m.seen && ui.is_rect_visible(row.response.rect) && ui.input(|i| i.focused) {
                read.push(m.clone());
            }
        }
        if let Some((id, pos)) = open_menu {
            self.menu = Some(menu::Open { id, pos, more: false, forwarding: false, fresh: true });
        }
        if let (Some((id, emoji)), Some(peer)) = (react, self.peer) {
            self.change(peer, Op::React { id, emoji, at: usage::now_millis() });
        }
        if let Some(id) = toggle {
            if let Some(set) = self.chosen.as_mut() {
                if !set.remove(&id) {
                    set.insert(id);
                }
            }
        }
        // room for the floating box
        ui.add_space(room);
    }
}

/// The answer of one emoji to a message: who gave it (their small faces), and whether one of them is this user.
struct Pill {
    emoji: String,
    faces: Vec<(String, Option<egui::Image<'static>>)>,
    mine: bool,
}

const PILL_H: f32 = 24.0;
/// The sizes inside a pill: the emoji and the small faces.
const PILL_ICON: f32 = 16.0;

fn pill_width(p: &Pill) -> f32 {
    8.0 + PILL_ICON + 5.0 + p.faces.len() as f32 * (PILL_ICON + 3.0) + 3.0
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
        // read: green, the one bright mark
        Mark::Read => egui::Color32::from_rgb(52, 211, 105),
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
/// line, or under it when that line is full. `quote`: who said what it answers, shown above the words.
#[allow(clippy::too_many_arguments)]
fn bubble(ui: &mut egui::Ui, salt: &str, text: &str, fill: egui::Color32, ink: egui::Color32, clock: &str, clock_ink: egui::Color32, mark: Option<Mark>, radius: egui::CornerRadius, quote: Option<(&str, &str)>, accent: egui::Color32, pills: &[Pill]) -> Option<(String, bool)> {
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
    // with answers under the words, the time goes to their row
    let fits = last + room <= room_for_text && pills.is_empty();
    // the width of what is inside the bubble: exactly what is needed (a pixel over, so that the text never wraps again)
    let mut inner = (if fits { galley.size().x.max(last + room) } else { galley.size().x }).ceil() + 1.0;
    if !pills.is_empty() {
        let width: f32 = pills.iter().map(|p| pill_width(p) + 6.0).sum();
        inner = inner.max((width + 10.0 + room).min(room_for_text.max(width + room)));
    }
    // the quote needs some room too (at most what the text has)
    let quote_font = egui::FontId::proportional(13.0);
    if let Some((who, said)) = quote {
        let w = ui.painter().layout_no_wrap(who.to_string(), egui::FontId::proportional(12.5), accent).size().x.max(ui.painter().layout_no_wrap(said.to_string(), quote_font.clone(), ink).size().x);
        inner = inner.max((w + 14.0).min(room_for_text));
    }
    // the bubble is put where its column says (at the right, for mine) and is only as wide as that
    let clicked = ui.allocate_ui_with_layout(egui::vec2(inner + side, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        egui::Frame::new().fill(fill).corner_radius(radius).inner_margin(MARGIN).show(ui, |ui| {
            let mut clicked: Option<(String, bool)> = None;
            ui.set_width(inner);
            if let Some((who, said)) = quote {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(inner, 38.0), egui::Sense::hover());
                ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(2.5, rect.height())), 1.0, accent);
                ui.painter().text(rect.min + egui::vec2(9.0, 1.0), egui::Align2::LEFT_TOP, who, egui::FontId::proportional(12.5), accent);
                let mut quoted = LayoutJob::simple_singleline(said.chars().take(120).collect(), quote_font.clone(), ink.gamma_multiply(0.85));
                quoted.wrap = egui::text::TextWrapping::truncate_at_width((inner - 11.0).max(10.0));
                let galley = ui.painter().layout_job(quoted);
                ui.painter().galley(rect.min + egui::vec2(9.0, 19.0), galley, ink);
                ui.add_space(4.0);
            }
            let label = ui.add(egui::Label::new(job).selectable(true));
            let right = label.rect.left() + inner;
            let mut line = if fits { label.rect.bottom() - 9.5 } else { label.rect.bottom() + 8.5 };
            if !pills.is_empty() {
                // the answers at the left of a row of their own, the time at its right end
                ui.add_space(6.0);
                let (row, _) = ui.allocate_exact_size(egui::vec2(inner, PILL_H), egui::Sense::hover());
                line = row.center().y + 3.0;
                let mut x = row.left();
                for pill in pills {
                    let rect = egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(pill_width(pill), PILL_H));
                    x += rect.width() + 6.0;
                    let resp = ui.interact(rect, ui.make_persistent_id(("dm-pill", salt, &pill.emoji)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let tint = if pill.mine { 0.30 } else { 0.18 };
                    ui.painter().rect_filled(rect, PILL_H / 2.0, ink.gamma_multiply(if resp.hovered() { tint + 0.08 } else { tint }));
                    emoji::paint(ui, &pill.emoji, egui::Rect::from_center_size(egui::pos2(rect.left() + 8.0 + PILL_ICON / 2.0, rect.center().y), egui::Vec2::splat(PILL_ICON)));
                    for (n, (who, face)) in pill.faces.iter().enumerate() {
                        let spot = egui::Rect::from_center_size(egui::pos2(rect.left() + 8.0 + PILL_ICON + 5.0 + PILL_ICON / 2.0 + n as f32 * (PILL_ICON + 3.0), rect.center().y), egui::Vec2::splat(PILL_ICON));
                        match face {
                            Some(image) => image.clone().corner_radius(PILL_ICON / 2.0).paint_at(ui, spot),
                            None => widgets::letter_face(ui.painter(), spot, who),
                        }
                    }
                    if resp.clicked() {
                        clicked = Some((pill.emoji.clone(), pill.mine));
                    }
                }
            } else if !fits {
                ui.add_space(16.0);
            }
            let ticks = if mark.is_some() { TICKS_W } else { 0.0 };
            ui.painter().text(egui::pos2(right - ticks, line), egui::Align2::RIGHT_CENTER, clock, small, clock_ink);
            if let Some(mark) = mark {
                paint_ticks(ui, salt, right, line, mark, clock_ink);
            }
            clicked
        })
        .inner
    })
    .inner;
    clicked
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

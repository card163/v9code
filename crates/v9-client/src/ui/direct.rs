//! Private conversations. Platform requests carry only directory and connection setup data.
mod history;
mod link;
mod network;
use super::*;
use crate::{
    account::{api_error, request, DirectEvent, Session},
    remote::secure,
};
use history::{History, Message, Packet};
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
}
impl Direct {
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
                c.preview = m.text.chars().take(160).collect();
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
            Packet::Text { id, text, at }
                if user != self.me
                    && at <= 253_402_300_799
                    && uuid::Uuid::parse_str(&id).is_ok()
                    && !text.trim().is_empty()
                    && text.chars().count() <= 4000 =>
            {
                let m = Message {
                    id,
                    mine: false,
                    text,
                    at,
                    delivered: true,
                    seen: false,
                };
                if self.commit(user, &m, true) {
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
            Packet::Copy { peer, message }
                if user == self.me
                    && message.at <= 253_402_300_799
                    && message.text.chars().count() <= 4000
                    && uuid::Uuid::parse_str(&message.id).is_ok()
                    && self.contacts.iter().any(|c| c.id == peer) =>
            {
                if self.commit(peer, &message, false)
                    && ((message.mine && !message.delivered) || (!message.mine && message.seen))
                {
                    self.send_to(peer, &message.packet());
                }
            }
            _ => {}
        }
    }
    fn enqueue(&mut self, peer: u64) {
        let text = self.drafts.get(&peer).map_or("", |s| s.trim()).to_owned();
        if text.is_empty() {
            return;
        }
        let m = Message {
            id: uuid::Uuid::new_v4().to_string(),
            mine: true,
            text,
            at: usage::now_secs(),
            seen: false,
            delivered: false,
        };
        if self.commit(peer, &m, true) {
            self.drafts.remove(&peer);
            self.send_to(peer, &m.packet());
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
        let rows = self.history.list(id);
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(&contact.name);
                ui.weak(format!("#{id} · {status}"));
                if !connecting {
                    retry = ui.small_button("重新连接").clicked();
                }
            });
            ui.separator();
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.horizontal(|ui| {
                    let draft = self.drafts.entry(id).or_default();
                    let edit = ui.add(
                        egui::TextEdit::singleline(draft)
                            .id_salt(("dm", id))
                            .char_limit(4000)
                            .hint_text("输入消息")
                            .desired_width((ui.available_width() - 80.).max(40.)),
                    );
                    let enabled = !draft.trim().is_empty();
                    send = ui.add_enabled(enabled, egui::Button::new("发送")).clicked()
                        || (enabled
                            && edit.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                    if send {
                        edit.request_focus();
                    }
                });
                ui.separator();
                ui.allocate_ui_with_layout(
                    ui.available_size(),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(("dm-history", id))
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if rows.len() > self.limit && ui.button("加载更早的消息").clicked()
                                {
                                    self.limit += 50;
                                }
                                if rows.is_empty() {
                                    ui.weak("暂无消息");
                                }
                                for m in &rows[rows.len().saturating_sub(self.limit)..] {
                                    let layout = if m.mine {
                                        egui::Layout::right_to_left(egui::Align::Min)
                                    } else {
                                        egui::Layout::left_to_right(egui::Align::Min)
                                    };
                                    let row = ui.with_layout(layout, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_max_width(ui.available_width() * 0.76);
                                            let state = if !m.mine {
                                                ""
                                            } else if m.seen {
                                                " · 已读"
                                            } else if m.delivered {
                                                " · 已送达"
                                            } else {
                                                " · 待发送"
                                            };
                                            ui.weak(format!(
                                                "{}{state}",
                                                usage_resets::local_stamp(m.at)
                                            ));
                                            let p = theme::pal(ui);
                                            egui::Frame::new()
                                                .fill(if m.mine { p.bubble } else { p.side })
                                                .corner_radius(9.)
                                                .inner_margin(10.)
                                                .show(ui, |ui| {
                                                    ui.add(
                                                        egui::Label::new(&m.text)
                                                            .wrap()
                                                            .selectable(true),
                                                    );
                                                });
                                            ui.add_space(6.);
                                        });
                                    });
                                    if !m.mine
                                        && !m.seen
                                        && ui.is_rect_visible(row.response.rect)
                                        && ui.input(|i| i.focused)
                                    {
                                        read.push(m.clone());
                                    }
                                }
                            });
                    },
                );
            });
        });
        for mut m in read {
            m.seen = true;
            if self.commit(id, &m, true) {
                self.send_to(id, &m.packet());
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

#[cfg(test)]
mod tests;

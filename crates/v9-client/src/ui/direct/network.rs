use super::*;
use crate::remote::direct::{Offer, Options};
use base64::{engine::general_purpose::STANDARD, Engine};

/// What it takes to leave a message for a device at the platform.
#[derive(Clone)]
pub(super) struct Mail {
    pub base: String,
    pub token: String,
    pub device: String,
    pub identity: secure::Identity,
    pub repaint: std::sync::Arc<dyn Fn() + Send + Sync>,
}
#[derive(Deserialize)]
pub(super) struct Item {
    id: u64,
    from_device: String,
    from_user: u64,
    blob: String,
}
/// What waits for this device at the platform.
#[derive(Deserialize)]
pub(super) struct Inbox {
    items: Vec<Item>,
    #[serde(default)]
    more: bool,
}
/// Who and what a sealed message is for: it opens nowhere else.
pub(super) fn context(from: &str, to: &str) -> String {
    format!("v9-dm-mail-v1\n{from}\n{to}")
}
fn fetch_inbox(mail: &Mail) -> mpsc::Receiver<Result<Inbox, String>> {
    let (tx, rx) = mpsc::channel();
    let mail = mail.clone();
    std::thread::spawn(move || {
        let result = request(&mail.base, "GET", "/api/dm/mailbox", Some(&mail.token), None).and_then(|r| {
            if r.status != 200 {
                return Err(api_error(&r));
            }
            serde_json::from_value(r.body).map_err(|_| "无法读取离线消息".to_owned())
        });
        let _ = tx.send(result);
        (mail.repaint)();
    });
    rx
}
fn acknowledge(mail: &Mail, ids: Vec<u64>) {
    let mail = mail.clone();
    std::thread::spawn(move || {
        let _ = request(&mail.base, "POST", "/api/dm/mailbox/ack", Some(&mail.token), Some(&serde_json::json!({ "ids": ids })));
        (mail.repaint)();
    });
}

#[derive(Deserialize)]
pub(super) struct Directory {
    pub me: u64,
    pub contacts: Vec<Contact>,
    pub devices: Vec<(u64, String, String)>,
    #[serde(default)]
    pub offline: Vec<(u64, String, String)>,
}
pub(super) struct Signal {
    pub from: String,
    pub call: String,
    pub answer: bool,
    pub offer: Offer,
}

pub(super) fn discover(s: Session, announce: bool) -> mpsc::Receiver<Result<Directory, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if announce {
            let _ = request(&s.base, "POST", "/api/dm/online", Some(&s.token), None);
        }
        let result =
            request(&s.base, "GET", "/api/dm/devices", Some(&s.token), None).and_then(|r| {
                if r.status != 200 {
                    return Err(api_error(&r));
                }
                serde_json::from_value(r.body).map_err(|_| "无法读取直连设备目录".to_owned())
            });
        let _ = tx.send(result);
        (s.repaint)();
    });
    rx
}
fn signal(s: Session, to: String, call: String, answer: bool, mut offer: Offer) {
    offer.addrs.truncate(16);
    let body = serde_json::json!({"to":to,"call":call,"answer":answer,"fp":offer.fp,"token":offer.token,"addrs":offer.addrs});
    std::thread::spawn(move || {
        let _ = request(
            &s.base,
            "POST",
            "/api/dm/signal",
            Some(&s.token),
            Some(&body),
        );
    });
}
impl Direct {
    fn dial(&mut self, s: &Session, id: String, call: String, offer: Option<Offer>) {
        let Some(&(user, key)) = self.devices.get(&id) else {
            return;
        };
        if self.links.len() >= 32 {
            return;
        }
        let (base, token) = (s.base.clone(), s.token.clone());
        let options = Options::new(Box::new(move || {
            crate::remote::manager::stun_servers(&base, &token)
        }));
        self.links.insert(
            id,
            Link::start(user, key, call, offer, options, s.repaint.clone()),
        );
    }
    fn incoming(&mut self, s: &Session, sig: Signal) {
        let Signal {
            from,
            call,
            answer,
            offer,
        } = sig;
        if answer {
            if let Some(l) = self
                .links
                .get(&from)
                .filter(|l| l.initiator && l.call == call)
            {
                l.answer(offer);
            }
            return;
        }
        // Simultaneous offers converge on the lower device ID as initiator.
        if let Some(l) = self.links.get(&from) {
            if l.call == call || (l.initiator && !l.ready() && s.device < from) {
                return;
            }
        }
        self.dial(s, from, call, Some(offer));
    }
    /// Leaves `packet` at the platform for each device of `peer` that has no open link, sealed for the device's key.
    pub(super) fn mail(&mut self, peer: u64, packet: &Packet) {
        let Some(mail) = self.mail.clone() else { return };
        let linked: HashSet<&String> = self.links.iter().filter(|(_, l)| l.ready()).map(|(d, _)| d).collect();
        let targets: Vec<(String, [u8; 32])> = self
            .offline
            .iter()
            .filter(|(u, ..)| *u == peer)
            .map(|(_, d, k)| (d.clone(), *k))
            .chain(self.devices.iter().filter(|(_, (u, _))| *u == peer).map(|(d, (_, k))| (d.clone(), *k)))
            .filter(|(d, _)| !linked.contains(d))
            .collect();
        let Ok(bytes) = serde_json::to_vec(packet) else { return };
        let key = packet.key();
        for (device, public) in targets {
            let marker = format!("{device}|{key}");
            if !self.mailed.insert(marker.clone()) {
                continue;
            }
            if let Packet::Text { id, .. } = packet {
                self.queued.insert(id.clone());
            }
            let (mail, bytes, key, failed) = (mail.clone(), bytes.clone(), key.clone(), self.mail_failed.clone());
            std::thread::spawn(move || {
                let sent = (|| {
                    let sealed = secure::seal_once(&mail.identity, &public, &context(&mail.device, &device), &bytes).ok()?;
                    let body = serde_json::json!({ "to": device, "key": key, "blob": STANDARD.encode(sealed) });
                    let r = request(&mail.base, "POST", "/api/dm/mailbox", Some(&mail.token), Some(&body)).ok()?;
                    (r.status == 200).then_some(())
                })();
                if sent.is_none() {
                    failed.lock().unwrap().push(marker);
                }
                (mail.repaint)();
            });
        }
    }
    /// Leaves what was never delivered at the platform, for the devices that are not on a link.
    fn flush_mail(&mut self) {
        let pending: Vec<(u64, Packet)> = self
            .history
            .chats
            .iter()
            .flat_map(|(peer, rows)| rows.iter().filter(|m| m.mine && !m.delivered).map(move |m| (*peer, m)))
            .map(|(peer, m)| (peer, m.packet(&self.history)))
            .collect();
        for (peer, packet) in pending {
            self.mail(peer, &packet);
        }
    }
    /// Takes in what was left for this device: opens each message with the key of the device that sealed it.
    pub(super) fn take_inbox(&mut self, inbox: Inbox) {
        let Some(mail) = self.mail.clone() else { return };
        let mut taken = Vec::new();
        for item in inbox.items {
            // gone from the list (or never on it): nobody to trust it to, so it is dropped
            taken.push(item.id);
            let sender = self
                .devices
                .get(&item.from_device)
                .map(|(u, k)| (*u, *k))
                .or_else(|| self.offline.iter().find(|(_, d, _)| *d == item.from_device).map(|(u, _, k)| (*u, *k)));
            let Some((user, key)) = sender.filter(|(u, _)| *u == item.from_user) else { continue };
            let Ok(blob) = STANDARD.decode(&item.blob) else { continue };
            let Ok(plain) = secure::open_once(&mail.identity, &key, &context(&item.from_device, &mail.device), &blob) else { continue };
            if let Ok(packet) = serde_json::from_slice::<Packet>(&plain) {
                self.receive(user, packet);
            }
        }
        if !taken.is_empty() {
            acknowledge(&mail, taken);
        }
        self.fetch_inbox = inbox.more;
    }
    pub fn tick(
        &mut self,
        session: Option<Session>,
        events: Vec<DirectEvent>,
        identity: &secure::Identity,
        path: &std::path::Path,
        ctx: &egui::Context,
    ) {
        let Some(s) = session else {
            if self.session.is_some() {
                *self = Self::default();
            }
            return;
        };
        if !self
            .session
            .as_ref()
            .is_some_and(|(base, token)| base == &s.base && token == &s.token)
        {
            *self = Self {
                session: Some((s.base.clone(), s.token.clone())),
                refresh: true,
                ..Default::default()
            };
        }
        if self.mail.as_ref().is_none_or(|m| m.token != s.token || m.device != s.device) {
            self.mail = Some(Mail { base: s.base.clone(), token: s.token.clone(), device: s.device.clone(), identity: identity.clone(), repaint: s.repaint.clone() });
        }
        for event in events {
            match event {
                DirectEvent::Online => {
                    self.announce = true;
                    self.refresh();
                }
                DirectEvent::Sync => self.refresh(),
                DirectEvent::Signal {
                    from,
                    call,
                    answer,
                    offer,
                } => {
                    let sig = Signal {
                        from,
                        call,
                        answer,
                        offer,
                    };
                    if self.devices.contains_key(&sig.from) {
                        self.incoming(&s, sig);
                    } else if self.waiting.len() < 32 {
                        self.waiting.push(sig);
                        self.refresh = true;
                    }
                }
            }
        }
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => self.pending = Some(rx),
                Err(_) => self.error = Some("设备目录连接中断".into()),
                Ok(Err(e)) => self.error = Some(e),
                Ok(Ok(directory)) => {
                    if self.me != directory.me {
                        match History::open(path, &s.base, directory.me) {
                            Ok(history) => {
                                self.history = history;
                                self.me = directory.me;
                            }
                            Err(e) => {
                                self.error = Some(format!("本机聊天记录读取失败：{e}"));
                                return;
                            }
                        }
                    }
                    self.error = None;
                    self.contacts = directory.contacts;
                    self.offline = directory
                        .offline
                        .iter()
                        .filter_map(|(user, device, key)| Some((*user, device.clone(), secure::parse_public(key)?)))
                        .collect();
                    self.devices = directory
                        .devices
                        .into_iter()
                        .filter_map(|(user, id, key)| {
                            Some((id, (user, secure::parse_public(&key)?)))
                        })
                        .collect();
                    self.links.retain(|id, l| {
                        self.devices.get(id) == Some(&(l.user, l.key))
                            || (l.ready()
                                && directory.offline.iter().any(|(user, device, key)| {
                                    device == id
                                        && *user == l.user
                                        && secure::parse_public(key) == Some(l.key)
                                }))
                    });
                    self.failed.clear();
                    if self
                        .peer
                        .is_some_and(|id| !self.contacts.iter().any(|c| c.id == id))
                    {
                        self.select(None);
                    }
                    self.summaries();
                    // what could not be told over a link goes to the platform, and what waits there is taken in
                    self.flush_mail();
                    self.fetch_inbox = true;
                    for sig in std::mem::take(&mut self.waiting) {
                        if self.refresh && !self.devices.contains_key(&sig.from) {
                            self.waiting.push(sig);
                        } else {
                            self.incoming(&s, sig);
                        }
                    }
                }
            }
        }
        if self.pending.is_none() && std::mem::take(&mut self.refresh) {
            self.pending = Some(discover(s.clone(), std::mem::take(&mut self.announce)));
        }
        // handing over failed: tried again after a while
        let failed: Vec<String> = std::mem::take(&mut *self.mail_failed.lock().unwrap());
        if !failed.is_empty() {
            for marker in &failed {
                self.mailed.remove(marker);
            }
            self.mail_retry = Some(Instant::now() + Duration::from_secs(30));
        }
        if self.mail_retry.is_some_and(|t| Instant::now() >= t) {
            self.mail_retry = None;
            self.flush_mail();
        }
        if let Some(t) = self.mail_retry {
            ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
        }
        // what waits for this device at the platform (once the directory is fresh: the senders' keys are in it)
        if let Some(rx) = self.inbox.take() {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => self.inbox = Some(rx),
                Err(_) | Ok(Err(_)) => {}
                Ok(Ok(inbox)) => self.take_inbox(inbox),
            }
        }
        if self.inbox.is_none() && !self.refresh && self.pending.is_none() && std::mem::take(&mut self.fetch_inbox) {
            if let Some(mail) = &self.mail {
                self.inbox = Some(fetch_inbox(mail));
            }
        }
        let targets: Vec<_> = self
            .devices
            .iter()
            .filter(|(id, (user, _))| {
                !self.links.contains_key(*id)
                    && !self.failed.contains(*id)
                    && (self.peer == Some(*user)
                        || (*user == self.me && s.device.as_str() < id.as_str())
                        || self
                            .history
                            .list(*user)
                            .iter()
                            .any(|m| m.mine && !m.delivered))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in targets {
            self.dial(&s, id, uuid::Uuid::new_v4().to_string(), None);
        }
        for device in self.links.keys().cloned().collect::<Vec<_>>() {
            for n in 0..64 {
                let l = self.links.get_mut(&device).unwrap();
                let user = l.user;
                let Some(change) = l.poll(identity, &s.device, &device) else {
                    break;
                };
                match change {
                    Change::Offer(offer) => signal(
                        s.clone(),
                        device.clone(),
                        l.call.clone(),
                        !l.initiator,
                        offer,
                    ),
                    Change::Ready => {
                        if user == self.me {
                            for (&peer, rows) in &self.history.chats {
                                for m in rows {
                                    l.send(&Packet::Copy {
                                        peer,
                                        message: m.clone(),
                                        blobs: self.history.blobs(m),
                                    });
                                }
                            }
                        } else {
                            for m in self.history.list(user) {
                                if (m.mine && !m.delivered) || (!m.mine && m.seen) {
                                    l.send(&m.packet(&self.history));
                                }
                            }
                        }
                    }
                    Change::Data(packet) => self.receive(user, packet),
                    Change::Closed => {
                        let was_ready = l.ready();
                        self.links.remove(&device);
                        if was_ready {
                            // A broken established route gets a fresh discovery attempt.
                            self.refresh = true;
                            ctx.request_repaint();
                        }
                        self.failed.insert(device.clone());
                        break;
                    }
                }
                if n == 63 {
                    ctx.request_repaint();
                }
            }
        }
        if self.links.values().any(|l| !l.ready()) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

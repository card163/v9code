use super::*;
use crate::remote::direct::{Offer, Options};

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

//! The sessions with other devices.
//!
//! As the **viewer** (controlling) this window shows another device's threads as copies in its own state
//! (`Thread::remote`) and passes what the user does in them on. As the **host** (controlled) it tells the
//! other device about its threads, keeps the conversations it watches up to date, and hands the commands
//! it receives to the window, which carries them out as if the user had done them here.
//!
//! No window code: the window calls `tick_viewers` and `tick_hosts` every frame.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::channel::{Bound, Channel, Event, Upgrade};
use super::direct;
use super::pipe;
use v9_core::acp;
use crate::model::RemoteView;
use super::proto::{self, AgentMeta, BotMeta, ChoiceMeta, ChoicesMeta, OptionMeta, ProjectMeta, ThreadMeta, ToHost, ToViewer};
use super::secure::Identity;
use super::sync::{self, Sent};
use crate::model::{State, Thread};

/// How many conversations a viewer may have streaming at once.
const MAX_WATCHES: usize = 8;
const MAX_THREADS: usize = 200;

/// This device, and what it needs to open a tunnel.
#[derive(Clone)]
pub struct Link {
    pub base: String,
    pub token: String,
    pub me: Identity,
    pub device: String,
    pub name: String,
    pub repaint: Arc<dyn Fn() + Send + Sync>,
}

/// The other device.
#[derive(Clone, Debug)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub key: [u8; 32],
}

/// What the user did in a copy of a remote thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Op {
    /// The id of the copy in this window's state.
    pub mirror: String,
    pub what: OpKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpKind {
    Rename(String),
    Delete,
    Send(String),
    Cancel,
    Answer { req: String, option: Option<String> },
    Choose { kind: String, value: String },
}

/// What the host has to do for a controlling device. The thread is one of the host's own.
#[derive(Debug, Clone, PartialEq)]
pub enum HostCmd {
    Staged { thread: String, text: String, incoming: Arc<super::attachments::Staged> },
    Send { thread: String, text: String },
    Attached { thread: String, text: String, items: Vec<super::attachments::Attachment> },
    Cancel { thread: String },
    Answer { thread: String, req: String, option: Option<String> },
    /// What the controlling device has typed in its box for the thread (empty: nothing).
    Draft { thread: String, text: String },
    /// Picks a mode, model or effort (`kind`: `mode`, `model`, `effort`).
    Choose { thread: String, kind: String, value: String },
    /// Starts a thread in a project of this device (none: outside the projects).
    NewThread { project_id: Option<String>, agent: Option<String> },
    SwitchAgent { thread: String, connection: String },
    AnswerQuestion { thread: String, title: String, text: Option<String> },
    RenameThread { thread: String, title: String },
    DeleteThread { thread: String },
    /// Shows a bot's conversation to the controlling device, making one if the bot has none.
    OpenBot { bot: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The tunnel and the handshake are being made.
    Connecting,
    Live,
    Closed(String),
}

/// What the window shows of a session.
#[derive(Clone, Debug)]
pub struct Info {
    pub device: String,
    pub name: String,
    pub status: Status,
    /// The frames go straight between the devices, not through the platform.
    pub direct: bool,
}

struct Viewer {
    local_key: [u8; 32],
    active_since: Instant,
    upload: Option<super::attachments::Outgoing>,
    upload_error: Option<String>,
    peer: Peer,
    channel: Channel,
    hello_as: String,
    status: Status,
    /// The id of the copy in the state, by the thread's id on the host.
    mirrors: HashMap<String, String>,
    watching: Option<String>,
    /// The host's protocol version (0 until it has said).
    host_version: u32,
    /// The host's projects, as its sidebar lists them.
    projects: Vec<ProjectMeta>,
    /// The thread and text the host is showing as typed here, and when it was last sent.
    draft_sent: Option<(String, String)>,
    draft_at: Option<Instant>,
    /// A new thread was asked of the host: the next one it lists is shown.
    awaiting_new: bool,
}

struct Host {
    voice_job: Option<Receiver<serde_json::Value>>,
    local_key: [u8; 32],
    completed: Option<(String, u64, Instant)>,
    incoming: Option<super::attachments::Incoming>,
    peer: Peer,
    channel: Channel,
    status: Status,
    greeted: bool,
    metas: Vec<ThreadMeta>,
    projects: Vec<ProjectMeta>,
    agents: Vec<AgentMeta>,
    bots: Vec<BotMeta>,
    watches: HashMap<String, Sent>,
    name_as: String,
}

pub struct Manager {
    viewers: Vec<Viewer>,
    hosts: Vec<Host>,
    /// The copies in the window's state: the backend asks whether a command is for one of them.
    mirrors: Arc<Mutex<HashSet<String>>>,
    ops_tx: Sender<Op>,
    ops_rx: Receiver<Op>,
}

impl Default for Manager {
    fn default() -> Self {
        let (ops_tx, ops_rx) = mpsc::channel();
        Manager { viewers: Vec::new(), hosts: Vec::new(), mirrors: Arc::default(), ops_tx, ops_rx }
    }
}

/// Direct connections can be turned off with `V9_DIRECT=off` (everything then goes through the platform).
/// Typing is sent at most this often (the last state always follows).
const TYPING_EVERY: Duration = Duration::from_millis(60);

fn with_direct(channel: Channel, link: &Link) -> Channel {
    if matches!(std::env::var("V9_DIRECT").as_deref(), Ok("off") | Ok("0")) {
        return channel;
    }
    let (base, token) = (link.base.clone(), link.token.clone());
    let options = Arc::new(move || {
        let (base, token) = (base.clone(), token.clone());
        direct::Options::new(Box::new(move || stun_servers(&base, &token)))
    });
    channel.with_direct(Upgrade { options, repaint: link.repaint.clone() })
}

/// The STUN servers the platform names (none: only addresses on the same network are tried).
pub(crate) fn stun_servers(base: &str, token: &str) -> Vec<String> {
    match crate::account::request(base, "GET", "/api/stun", Some(token), None) {
        Ok(reply) if reply.status == 200 => reply.body["servers"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The id of the copy of `thread` of `device` in the window's state.
pub fn mirror_id(device: &str, thread: &str) -> String {
    format!("remote:{device}:{thread}")
}

impl Manager {
    /// For the backend: which threads are copies, and where to put what is done in them.
    pub fn routes(&self) -> (Arc<Mutex<HashSet<String>>>, Sender<Op>) {
        (self.mirrors.clone(), self.ops_tx.clone())
    }

    /// What the user did in copies and has not been sent yet (tests).
    #[cfg(test)]
    pub(crate) fn pending_ops(&self) -> Vec<Op> {
        self.ops_rx.try_iter().collect()
    }

    // ------------------------------------------------------------ viewer

    /// Starts controlling `peer` through `tunnel`. An earlier session with the same device is ended.
    /// `Err`: the key of the device is not a usable one.
    pub fn open_viewer(&mut self, link: &Link, peer: Peer, tunnel: &str, state: &mut State) -> Result<(), String> {
        let bound = Bound { tunnel: tunnel.to_string(), controller: link.device.clone(), controlled: peer.id.clone() };
        let pipe = pipe::open(&link.base, &link.token, tunnel, link.repaint.clone());
        let channel = with_direct(Channel::controller(pipe, link.me.clone(), peer.key, bound).map_err(|e| e.to_string())?, link);
        let local_key = link.me.public_bytes();
        let upload = self.viewers.iter_mut().find(|v| v.peer.id == peer.id && v.peer.key == peer.key && v.local_key == local_key)
            .and_then(|v| v.upload.take()).filter(|u| u.resumable && u.touched.elapsed() < super::attachments::RETENTION);
        self.close_viewer(&peer.id, state);
        self.viewers.push(Viewer { local_key, active_since: Instant::now(), upload, upload_error: None, peer, channel, hello_as: link.name.clone(), status: Status::Connecting, mirrors: HashMap::new(), watching: None, host_version: 0, projects: Vec::new(), draft_sent: None, draft_at: None, awaiting_new: false });
        Ok(())
    }

    pub fn pending_upload(&self, device: &str) -> Option<&str> {
        self.viewers.iter().find(|v| v.peer.id == device)?.upload.as_ref().map(|u| u.id.as_str())
    }

    pub fn retry_uploads(&mut self) -> Vec<(Peer, String)> {
        let mut retry = vec![];
        for v in &mut self.viewers {
            if !matches!(v.status, Status::Closed(_)) { continue; }
            let Some(u) = v.upload.as_mut() else { continue };
            if !u.resumable || u.connecting || Instant::now() < u.retry_at { continue; }
            u.retry_at = Instant::now() + Duration::from_secs((2u64 << u.attempts.min(4)).min(30));
            u.attempts += 1;
            retry.push((v.peer.clone(), u.id.clone()));
        }
        retry
    }

    pub fn retry_pending(&mut self, device: &str, id: &str, pending: bool) -> bool {
        let Some(v) = self.viewers.iter_mut().find(|v| v.peer.id == device && matches!(v.status, Status::Closed(_))) else { return false };
        let Some(u) = v.upload.as_mut().filter(|u| u.id == id) else { return false };
        u.connecting = pending;
        true
    }

    pub fn upload_error(&mut self) -> Option<String> {
        self.viewers.iter_mut().find_map(|v| v.upload_error.take())
    }

    pub fn progress(&self, mirror: &str) -> Option<(u64,u64)> {
        let u = self.viewers.iter().find_map(|v| v.upload.as_ref().filter(|u| mirror_id(&v.peer.id, &u.thread) == mirror))?;
        Some((u.confirmed, u.total))
    }

    pub fn send_files(&mut self, mirror: &str, text: String, paths: &[std::path::PathBuf], mut items: Vec<super::attachments::Attachment>) -> Result<(), String> {
        let v = self.viewers.iter_mut().find(|v| v.status == Status::Live && v.mirrors.values().any(|m| m == mirror)).ok_or("Remote device disconnected")?;
        if v.upload.is_some() { return Err("File transfer in progress".into()); }
        if paths.is_empty() || v.host_version < 6 {
            for path in paths {
                items.push(super::attachments::Attachment::file(path).map_err(|_| "Update the remote device to send large files")?);
                super::attachments::check(&items).map_err(|_| "Update the remote device to send large files")?;
            }
            return self.send_attached(mirror, text, items);
        }
        let thread = v.mirrors.iter().find(|(_,m)| m.as_str()==mirror).unwrap().0.clone();
        let (mut upload, msg) = super::attachments::Outgoing::start(thread, text, paths, items)?;
        upload.resumable = v.host_version >= 7;
        if !v.channel.send(&serde_json::to_string(&msg).map_err(|e|e.to_string())?) { return Err("Remote device disconnected".into()); }
        v.upload = Some(upload);
        Ok(())
    }

    /// Legacy bounded messages and prepared images.

    pub fn send_attached(&mut self, mirror: &str, text: String, items: Vec<super::attachments::Attachment>) -> Result<(), String> {
        super::attachments::check(&items)?;
        if text.len() > proto::MAX_TEXT { return Err("Message too long".into()); }
        for viewer in &mut self.viewers {
            if viewer.status != Status::Live { continue; }
            let Some((thread, _)) = viewer.mirrors.iter().find(|(_, m)| m.as_str() == mirror) else { continue };
            if viewer.host_version < 5 { return Err("Update the remote device to send attachments".into()); }
            let msg = ToHost::Attached { thread: thread.clone(), text, items };
            let json = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
            if viewer.channel.send(&json) { return Ok(()); }
            break;
        }
        Err("Remote device disconnected".into())
    }

    pub fn can_start_thread(&self, device: &str) -> bool {
        self.viewers.iter().any(|v| v.peer.id == device && v.status == Status::Live && v.host_version >= 3)
    }

    /// Asks that device to start a thread in `project_id` (its id on that device; none: outside the projects).
    /// The thread is shown when the device lists it.
    pub fn start_thread(&mut self, device: &str, project_id: Option<String>) {
        if !self.can_start_thread(device) {
            return;
        }
        if let Some(viewer) = self.viewers.iter_mut().find(|v| v.peer.id == device) {
            viewer.awaiting_new = true;
            send(&mut viewer.channel, &ToHost::NewThread { project_id, agent: None });
        }
    }

    /// Ends the session and removes the copies of that device's threads.
    pub fn close_viewer(&mut self, device: &str, state: &mut State) {
        if let Some(i) = self.viewers.iter().position(|v| v.peer.id == device) {
            let mut viewer = self.viewers.remove(i);
            if let Some(u) = viewer.upload.take() {
                send(&mut viewer.channel, &ToHost::AbortFiles { id: u.id });
            }
            viewer.channel.close();
        }
        remove_mirrors(state, device);
        self.publish_mirrors();
    }

    pub fn viewers(&self) -> Vec<Info> {
        self.viewers.iter().map(|v| Info { device: v.peer.id.clone(), name: v.peer.name.clone(), status: v.status.clone(), direct: v.channel.is_direct() }).collect()
    }

    /// Every frame: takes in what the hosts said, and asks for the conversation on screen.
    pub fn tick_viewers(&mut self, state: &mut State) {
        let selected = state.selected.clone();
        let ops: Vec<Op> = self.ops_rx.try_iter().collect();
        for viewer in &mut self.viewers {
            for event in viewer.channel.poll() {
                match event {
                    Event::Ready(_) => {
                        viewer.status = Status::Live;
                        send(&mut viewer.channel, &ToHost::Hello { version: proto::VERSION, name: viewer.hello_as.clone() });
                    }
                    Event::Message(text) => match serde_json::from_str::<ToViewer>(&text) {
                        Ok(message) => viewer.on_message(message, state),
                        Err(_) => {
                            viewer.upload = None;
                            viewer.status = Status::Closed(crate::i18n::tr("The other device sent something this version does not understand").to_string());
                        }
                    },
                    Event::Direct(_) => {}
                    Event::Closed(reason) => {
                        let transient = ["The connection was lost", "The direct connection was lost", "The other device disconnected", "Cannot reach the platform", "The connection request expired"]
                            .iter().any(|s| reason == crate::i18n::tr(s));
                        if !transient { viewer.upload = None; }
                        viewer.status = Status::Closed(reason);
                        remove_mirrors(state, &viewer.peer.id);
                        viewer.mirrors.clear();
                    }
                }
            }
            if !matches!(viewer.status, Status::Closed(_)) && viewer.upload.as_ref().is_some_and(|u| u.resumable && u.touched.max(viewer.active_since).elapsed() > Duration::from_secs(120)) {
                viewer.channel.close();
                viewer.status = Status::Closed(crate::i18n::tr("The connection was lost").into());
                remove_mirrors(state, &viewer.peer.id);
                viewer.mirrors.clear();
            }
            if viewer.upload.as_ref().is_some_and(|u| u.touched.elapsed() >= super::attachments::RETENTION ||
                (!u.resumable && (viewer.status != Status::Live || u.touched.elapsed() > Duration::from_secs(120)))) {
                if let Some(u) = viewer.upload.take() {
                    send(&mut viewer.channel, &ToHost::AbortFiles { id: u.id });
                    viewer.upload_error = Some("File transfer interrupted".into());
                }
            }
            if viewer.status != Status::Live {
                continue;
            }
            // what the user did in a copy goes to its host
            for op in ops.iter().filter(|op| viewer.mirrors.values().any(|m| *m == op.mirror)) {
                let Some(thread) = viewer.mirrors.iter().find(|(_, m)| **m == op.mirror).map(|(t, _)| t.clone()) else { continue };
                if viewer.host_version < 2 && matches!(op.what, OpKind::Choose { .. }) {
                    continue;
                }
                if viewer.host_version < 4 && matches!(op.what, OpKind::Rename(_) | OpKind::Delete) {
                    continue;
                }
                let message = match &op.what {
                    OpKind::Rename(title) => ToHost::RenameThread { thread, title: title.clone() },
                    OpKind::Delete => ToHost::DeleteThread { thread },
                    OpKind::Send(text) => ToHost::Send { thread, text: text.clone() },
                    OpKind::Cancel => ToHost::Cancel { thread },
                    OpKind::Answer { req, option } => ToHost::Answer { thread, req: req.clone(), option: option.clone() },
                    OpKind::Choose { kind, value } => ToHost::Choose { thread, kind: kind.clone(), value: value.clone() },
                };
                send(&mut viewer.channel, &message);
            }
            // only the conversation on screen is streamed
            let wanted = selected.as_deref().and_then(|s| viewer.mirrors.iter().find(|(_, m)| m.as_str() == s).map(|(t, _)| t.clone()));
            if wanted != viewer.watching {
                if let Some(old) = viewer.watching.take() {
                    send(&mut viewer.channel, &ToHost::Unwatch { thread: old });
                }
                if let Some(new) = wanted {
                    send(&mut viewer.channel, &ToHost::Watch { thread: new.clone() });
                    viewer.watching = Some(new);
                }
            }
        }
        // a session that ended is kept so the window can say why, until the user dismisses it
        self.publish_mirrors();
    }

    /// What the user has typed in the box while looking at `mirror` (a copy of a host's thread, or None):
    /// the host shows it as it is typed. Called every frame; true when a change is waiting for its turn.
    pub fn viewer_typing(&mut self, mirror: Option<&str>, text: &str) -> bool {
        let mut waiting = false;
        for viewer in &mut self.viewers {
            if viewer.status != Status::Live || viewer.host_version < 2 {
                continue;
            }
            let wanted = mirror
                .filter(|_| !text.is_empty())
                .and_then(|m| viewer.mirrors.iter().find(|(_, x)| x.as_str() == m).map(|(t, _)| (t.clone(), text.to_string())))
                .filter(|(_, t)| t.len() <= proto::MAX_TEXT);
            if viewer.draft_sent == wanted {
                continue;
            }
            if viewer.draft_at.is_some_and(|at| at.elapsed() < TYPING_EVERY) {
                waiting = true;
                continue;
            }
            if let Some((old, _)) = &viewer.draft_sent {
                if wanted.as_ref().map(|w| &w.0) != Some(old) {
                    send(&mut viewer.channel, &ToHost::Draft { thread: old.clone(), text: String::new() });
                }
            }
            if let Some((thread, text)) = &wanted {
                send(&mut viewer.channel, &ToHost::Draft { thread: thread.clone(), text: text.clone() });
            }
            viewer.draft_sent = wanted;
            viewer.draft_at = Some(Instant::now());
        }
        waiting
    }

    /// Forgets a session that ended.
    pub fn dismiss(&mut self, device: &str) {
        self.viewers.retain(|v| !(v.peer.id == device && matches!(v.status, Status::Closed(_))));
        self.hosts.retain(|h| h.incoming.is_some() || h.completed.is_some() || !(h.peer.id == device && matches!(h.status, Status::Closed(_))));
    }

    fn publish_mirrors(&self) {
        let all: HashSet<String> = self.viewers.iter().flat_map(|v| v.mirrors.values().cloned()).collect();
        if let Ok(mut set) = self.mirrors.lock() {
            *set = all;
        }
    }

    // -------------------------------------------------------------- host

    /// Starts being controlled by `peer` through `tunnel`; only a caller with `peer.key` is taken.
    pub fn open_host(&mut self, link: &Link, peer: Peer, tunnel: &str) {
        let local_key = link.me.public_bytes();
        let (incoming, completed) = self.hosts.iter_mut().find(|h| h.peer.id == peer.id && h.peer.key == peer.key && h.local_key == local_key)
            .map(|h| (h.incoming.take(), h.completed.take())).unwrap_or_default();
        self.close_host(&peer.id);
        let pipe = pipe::open(&link.base, &link.token, tunnel, link.repaint.clone());
        let bound = Bound { tunnel: tunnel.to_string(), controller: peer.id.clone(), controlled: link.device.clone() };
        let channel = with_direct(Channel::controlled(pipe, link.me.clone(), peer.key, bound), link);
        self.hosts.push(Host { voice_job:None, local_key, completed, incoming, peer, channel, status: Status::Connecting, greeted: false, metas: Vec::new(), projects: Vec::new(), agents: Vec::new(), bots: Vec::new(), watches: HashMap::new(), name_as: link.name.clone() });
    }

    /// Ends the session; the other device is told.
    pub fn close_host(&mut self, device: &str) {
        if let Some(i) = self.hosts.iter().position(|h| h.peer.id == device) {
            let mut host = self.hosts.remove(i);
            send(&mut host.channel, &ToViewer::Bye { reason: crate::i18n::tr("Disconnected").to_string() });
            host.channel.close();
        }
    }

    pub fn hosts(&self) -> Vec<Info> {
        self.hosts.iter().map(|h| Info { device: h.peer.id.clone(), name: h.peer.name.clone(), status: h.status.clone(), direct: h.channel.is_direct() }).collect()
    }

    /// Every frame: takes in the commands of the controlling devices, and sends what changed. The commands
    /// are returned for the window to carry out.
    pub fn tick_hosts(&mut self, state: &State, branch: Option<&str>) -> Vec<HostCmd> {
        self.tick_hosts_with_queue(state, branch, |_| 0, |_| Vec::new())
    }

    pub fn tick_hosts_with_queue(&mut self, state: &State, branch: Option<&str>, queued: impl Fn(&str) -> usize, questions: impl Fn(&str) -> Vec<proto::QuestionMeta>) -> Vec<HostCmd> {
        let mut commands = Vec::new();
        for host in &mut self.hosts {
            for event in host.channel.poll() {
                match event {
                    Event::Ready(_) => host.status = Status::Live,
                    Event::Message(text) => match serde_json::from_str::<ToHost>(&text) {
                        Ok(message) => host.on_message(message, state, branch, &mut commands),
                        Err(_) => {
                            send(&mut host.channel, &ToViewer::Bye { reason: "unknown message".into() });
                            host.channel.close();
                            host.status = Status::Closed(crate::i18n::tr("The other device sent something this version does not understand").to_string());
                        }
                    },
                    Event::Direct(_) => {}
                    Event::Closed(reason) => host.status = Status::Closed(reason),
                }
            }
            if host.completed.as_ref().is_some_and(|(_,_,at)| at.elapsed() >= super::attachments::RETENTION) { host.completed = None; }
            if host.incoming.as_ref().is_some_and(|u| u.touched.elapsed() >= super::attachments::RETENTION) {
                host.incoming = None;
            }
            if host.status != Status::Live || !host.greeted {
                continue;
            }
            let (mut metas, projects, agents, bots) = (metas(state, branch), project_metas(state), agent_metas(state), bot_metas(state));
            for m in metas.iter_mut().filter(|m| m.busy && host.watches.contains_key(&m.id)) {
                m.queued = queued(&m.id);
                m.questions = questions(&m.id);
                if let Some(t) = state.thread(&m.id) {
                    m.run_started_ms = t.turn_started.map(run_started_ms);
                    if let Some(crate::model::Item::Tool(tool)) = t.items.last() {
                        if matches!(tool.status.as_str(), "pending" | "in_progress") {
                            m.operation = Some(tool.explanation());
                        }
                    }
                }
            }
            if metas != host.metas || projects != host.projects || agents != host.agents || bots != host.bots {
                send(&mut host.channel, &ToViewer::Threads { threads: metas.clone(), projects: projects.clone(), agents: agents.clone(), bots: bots.clone() });
                host.metas = metas;
                host.projects = projects;
                host.agents = agents;
                host.bots = bots;
            }
            if let Some(rx)=&host.voice_job {
                match rx.try_recv() {
                    Ok(v)=>{
                        if v["t"]=="dictation" || v["thread"].as_str().is_some_and(|t|host.watches.contains_key(t)){send(&mut host.channel,&v);}
                        host.voice_job=None;
                    }
                    Err(mpsc::TryRecvError::Disconnected)=>host.voice_job=None,
                    Err(mpsc::TryRecvError::Empty)=>{}
                }
            }
            let mut gone = Vec::new();
            for (id, sent) in &mut host.watches {
                match state.thread(id).filter(|t| t.remote.is_none()) {
                    None => gone.push(id.clone()),
                    Some(thread) => {
                        for (from, len, items) in sent.diff(&thread.items) {
                            if let Ok(text) = serde_json::to_string(&ToViewer::Items { thread: id.clone(), from, len, items }) {
                                host.channel.send(&text);
                            }
                        }
                    }
                }
            }
            for id in gone {
                host.watches.remove(&id);
            }
        }
        commands
    }
}

impl Viewer {
    fn on_message(&mut self, message: ToViewer, state: &mut State) {
        match message {
            ToViewer::FileAck { id, offset, done, error } => {
                let Some(u) = self.upload.as_mut().filter(|u| u.id == id) else { return };
                if error.is_some() || done {
                    self.upload_error = error.or_else(|| (offset != u.total || u.sent != u.total).then(|| "File transfer interrupted".into()));
                    self.upload = None;
                    return;
                }
                let next = u.next(offset).and_then(|msg| serde_json::to_string(&msg).map_err(|e|e.to_string()));
                // poll() may have already closed the channel after decoding this ACK.
                // Keep the pending block for the next authenticated connection.
                if next.is_ok() && u.resumable && !self.channel.is_ready() { return; }
                if !next.as_ref().is_ok_and(|json| self.channel.send(json)) {
                    self.upload_error = Some(next.err().unwrap_or_else(|| "File transfer interrupted".into()));
                    self.upload = None;
                    send(&mut self.channel, &ToHost::AbortFiles { id });
                }
            }
            ToViewer::Welcome { version, name, threads, projects, .. } => {
                if let Some(u) = &self.upload {
                    if version >= 7 && u.resumable {
                        send(&mut self.channel, &u.resume());
                    } else {
                        self.upload = None;
                        self.upload_error = Some("File transfer interrupted".into());
                    }
                }
                self.host_version = version;
                if !name.is_empty() {
                    self.peer.name = name;
                }
                self.projects = projects;
                self.upsert(threads, state);
            }
            ToViewer::Threads { threads, projects, .. } => {
                self.projects = projects;
                self.upsert(threads, state);
            }
            ToViewer::Items { thread, from, len, items } => {
                let Some(mirror) = self.mirrors.get(&thread).cloned() else { return };
                let Some(copy) = state.thread_mut(&mirror) else { return };
                if sync::apply(&mut copy.items, from, len, items).is_err() {
                    // a part was lost: start that conversation again
                    copy.items.clear();
                    let _ = self.channel.send(&serde_json::to_string(&ToHost::Watch { thread }).unwrap_or_default());
                }
            }
            // only the phone asks for dictation
            ToViewer::Dictation { .. } | ToViewer::FileData { .. } => {}
            ToViewer::Bye { reason } => {
                self.upload = None;
                self.status = Status::Closed(reason);
                remove_mirrors(state, &self.peer.id);
                self.mirrors.clear();
                self.channel.close();
            }
        }
    }

    /// Makes the copies match the host's thread list.
    fn upsert(&mut self, threads: Vec<ThreadMeta>, state: &mut State) {
        let device = self.peer.id.clone();
        let listed: HashSet<&str> = threads.iter().map(|t| t.id.as_str()).collect();
        let gone: Vec<String> = self.mirrors.keys().filter(|t| !listed.contains(t.as_str())).cloned().collect();
        for thread in gone {
            if let Some(mirror) = self.mirrors.remove(&thread) {
                state.threads.retain(|t| t.id != mirror);
                if self.watching.as_deref() == Some(thread.as_str()) {
                    self.watching = None;
                }
                if state.selected.as_deref() == Some(mirror.as_str()) {
                    state.selected = own_thread(state);
                }
            }
        }
        // the host lists newest first; the window lists the last one first
        for meta in threads.into_iter().rev() {
            let mirror = mirror_id(&device, &meta.id);
            let is_new = !self.mirrors.contains_key(&meta.id);
            self.mirrors.insert(meta.id.clone(), mirror.clone());
            if is_new && self.awaiting_new {
                // the thread that was asked for is shown as soon as the host lists it
                self.awaiting_new = false;
                state.selected = Some(mirror.clone());
            }
            let busy = meta.busy || meta.connecting;
            if state.thread(&mirror).is_none() {
                state.threads.push(Thread::copy_of(mirror.clone(), &device, &meta.id));
            }
            let Some(copy) = state.thread_mut(&mirror) else { continue };
            copy.title = meta.title;
            copy.project = None;
            copy.parent = meta.parent.as_deref().map(|p| mirror_id(&device, p));
            copy.usage = meta.usage;
            copy.choices = choices_of(&meta.choices);
            if let Some(remote) = copy.remote.as_mut() {
                remote.view = RemoteView { can_edit: self.host_version >= 4, project_id: meta.project_id, project: meta.project, branch: meta.branch, agent: meta.agent, agent_kind: meta.agent_kind };
            }
            copy.live = true;
            copy.connecting = false;
            if busy && !copy.busy {
                copy.turn_started = Some(Instant::now());
            }
            if !busy {
                copy.turn_started = None;
            }
            copy.busy = busy;
        }
    }
}

impl Host {
    fn on_message(&mut self, message: ToHost, state: &State, branch: Option<&str>, commands: &mut Vec<HostCmd>) {
        // only this device's own conversations can be named: never a copy of another device's
        let own = |thread: &str| state.thread(thread).is_some_and(|t| t.remote.is_none() && (!t.start || t.offered));
        match message {
            ToHost::Voice {thread,name,transcribe} if own(&thread) && self.watches.contains_key(&thread) => {
                use serde_json::json;
                use base64::{engine::general_purpose::STANDARD,Engine};
                let mut reply=json!({"t":"voice_result","thread":thread,"name":name,"transcribe":transcribe});
                let path=crate::voice_note::path(&thread,&name).filter(|path|state.thread(&thread).is_some_and(|t|
                    t.items.iter().any(|i| matches!(i,crate::model::Item::User(s) if crate::runtime::attachments::files(s).contains(path)))));
                if let Some(path)=path.filter(|_|self.voice_job.is_none()){
                    let (tx,rx)=mpsc::channel();
                    self.voice_job=Some(rx);
                    std::thread::spawn(move||{
                        let result=if transcribe {crate::voice_note::transcript(&path)} else {
                            std::fs::read(path).map(|data|STANDARD.encode(data)).map_err(|_|"语音文件已失效".to_string())
                        };
                        match result {Ok(value)=>reply["value"]=json!(value),Err(e)=>reply["error"]=json!(e)}
                        let _=tx.send(reply);
                    });
                } else {
                    reply["error"]=json!(if self.voice_job.is_some() {"语音正在处理中，请稍后重试"}else{"找不到此语音"});
                    send(&mut self.channel,&reply);
                }
            }
            ToHost::Dictate { id, data } if self.greeted && id.len() <= 64 => {
                use serde_json::json;
                use base64::{engine::general_purpose::STANDARD,Engine};
                let fail = |channel: &mut Channel, why: &str| send(channel, &ToViewer::Dictation { id: id.clone(), text: None, error: Some(why.into()) });
                if self.voice_job.is_some() {
                    fail(&mut self.channel, "电脑正在识别上一段语音，请稍后重试");
                } else if data.len() > 4 << 20 {
                    fail(&mut self.channel, "录音太长");
                } else if !crate::voice::model_ready() {
                    // the model is fetched on the computer once; the phone must not wait for the download
                    std::thread::spawn(|| { let _ = crate::voice::recognize_clip(&vec![0.0; 16_000], 16_000); });
                    fail(&mut self.channel, "电脑正在下载语音识别模型，请稍后重试");
                } else {
                    match STANDARD.decode(data.as_bytes()) {
                        Err(_) => fail(&mut self.channel, "录音无法读取"),
                        Ok(bytes) => {
                            let (tx, rx) = mpsc::channel();
                            self.voice_job = Some(rx);
                            std::thread::spawn(move || {
                                let path = std::env::temp_dir().join(format!("v9-dictation-{}.m4a", id.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>()));
                                let result = std::fs::write(&path, bytes).map_err(|e| e.to_string()).and_then(|_| crate::voice_note::transcript(&path));
                                let _ = std::fs::remove_file(&path);
                                let reply = match result {
                                    Ok(text) => json!({"t":"dictation","id":id,"text":text}),
                                    Err(e) => json!({"t":"dictation","id":id,"error":e}),
                                };
                                let _ = tx.send(reply);
                            });
                        }
                    }
                }
            }
            ToHost::FetchFile { thread, path } if own(&thread) && self.watches.contains_key(&thread) && path.len() <= 1024 => {
                use base64::{engine::general_purpose::STANDARD, Engine};
                let read = || -> Result<String, String> {
                    let p = std::path::Path::new(&path);
                    // only a file the agent itself named in this conversation, by an absolute path ...
                    let named = state.thread(&thread).is_some_and(|t| t.items.iter().any(|i| matches!(i, crate::model::Item::Agent(text) if text.contains(&path))));
                    if !named || !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                        return Err("这个文件不能查看".into());
                    }
                    // ... and never what holds secrets
                    if secret_path(p) {
                        return Err("为了安全，这个文件不能在手机上查看".into());
                    }
                    let meta = std::fs::metadata(p).map_err(|_| "文件不存在或已被移动".to_string())?;
                    if !meta.is_file() {
                        return Err("这不是一个文件".into());
                    }
                    if meta.len() > MAX_FETCH {
                        return Err("文件超过 20 MB，请在电脑上查看".into());
                    }
                    std::fs::read(p).map(|b| STANDARD.encode(b)).map_err(|_| "读取文件失败".to_string())
                };
                let reply = match read() {
                    Ok(data) => ToViewer::FileData { thread, path, data: Some(data), error: None },
                    Err(e) => ToViewer::FileData { thread, path, data: None, error: Some(e) },
                };
                send(&mut self.channel, &reply);
            }
            ToHost::ResumeFiles { id } if self.greeted && id.len() <= 64 => {
                let (offset, done, error) = if let Some((_, total, _)) = self.completed.as_ref().filter(|(last,_,_)| *last == id) {
                    (*total, true, None)
                } else if let Some(r) = self.incoming.as_ref().filter(|r| r.id == id && own(&r.thread)) {
                    (r.offset, false, None)
                } else {
                    (0, false, Some("File transfer interrupted".into()))
                };
                send(&mut self.channel, &ToViewer::FileAck { id, offset, done, error });
            }
            ToHost::StartFiles { id, spec } if self.greeted && id.len() <= 64 => {
                if self.incoming.as_ref().is_some_and(|r| r.id == id && r.offset == 0 && r.thread == spec.thread && own(&r.thread)) {
                    send(&mut self.channel, &ToViewer::FileAck { id, offset: 0, done: false, error: None });
                    return;
                }
                // A new transfer from this authenticated peer supersedes an abandoned one.
                let error = if !own(&spec.thread) || self.incoming.as_ref().is_some_and(|r| r.id == id) {
                    Some("Cannot start file transfer".to_string())
                } else {
                    super::attachments::Incoming::start(id.clone(), spec).map(|r| self.incoming = Some(r)).err()
                };
                send(&mut self.channel, &ToViewer::FileAck { id, offset: 0, done: false, error });
            }
            ToHost::AbortFiles { id } if self.incoming.as_ref().is_some_and(|r| r.id == id) => self.incoming = None,
            ToHost::FileBlock { id, offset, data } if self.incoming.as_ref().is_some_and(|r| r.id == id) => {
                let mut r = self.incoming.take().unwrap();
                let error = if own(&r.thread) { r.push(offset, data).err() } else { Some("Thread unavailable".into()) };
                let done = r.offset == r.total && error.is_none();
                let offset = r.offset;
                if done {
                    self.completed = Some((id.clone(), offset, Instant::now()));
                    commands.push(HostCmd::Staged { thread: r.thread, text: r.text, incoming: Arc::new(super::attachments::Staged(r.received)) });
                } else if error.is_none() {
                    self.incoming = Some(r);
                }
                send(&mut self.channel, &ToViewer::FileAck { id, offset, done, error });
            }
            ToHost::Hello { name, .. } => {
                if !name.is_empty() {
                    self.peer.name = name;
                }
                if !self.greeted {
                    self.greeted = true;
                    self.metas = metas(state, branch);
                    self.projects = project_metas(state);
                    send(&mut self.channel, &ToViewer::Welcome { version: proto::VERSION, name: self.name_as.clone(), threads: self.metas.clone(), projects: self.projects.clone(), agents: agent_metas(state), bots: bot_metas(state) });
                }
            }
            ToHost::Watch { thread } if own(&thread) => {
                if self.watches.len() < MAX_WATCHES || self.watches.contains_key(&thread) {
                    // a fresh start: everything is sent again
                    self.watches.insert(thread, Sent::default());
                }
            }
            ToHost::Unwatch { thread } => {
                self.watches.remove(&thread);
            }
            ToHost::Attached { thread, text, items } if own(&thread) && text.len() <= proto::MAX_TEXT && super::attachments::check(&items).is_ok() => {
                commands.push(HostCmd::Attached { thread, text, items });
            }
            ToHost::Send { thread, text } if own(&thread) && !text.trim().is_empty() && text.len() <= proto::MAX_TEXT => commands.push(HostCmd::Send { thread, text }),
            ToHost::Cancel { thread } if own(&thread) => commands.push(HostCmd::Cancel { thread }),
            ToHost::Choose { thread, kind, value } if own(&thread) && matches!(kind.as_str(), "mode" | "model" | "effort") && value.len() <= 256 => commands.push(HostCmd::Choose { thread, kind, value }),
            ToHost::Draft { thread, text } if own(&thread) && text.len() <= proto::MAX_TEXT => commands.push(HostCmd::Draft { thread, text }),
            ToHost::Answer { thread, req, option } if own(&thread) => commands.push(HostCmd::Answer { thread, req, option }),
            ToHost::RenameThread { thread, title } if own(&thread) && !title.trim().is_empty() && !title.contains(char::is_control) && title.chars().count() <= 100 => {
                commands.push(HostCmd::RenameThread { thread, title: title.trim().to_owned() });
            }
            ToHost::DeleteThread { thread } if own(&thread) => commands.push(HostCmd::DeleteThread { thread }),
            ToHost::OpenBot { bot } if state.bot.profiles.iter().any(|b| b.id == bot && !b.name.trim().is_empty()) => commands.push(HostCmd::OpenBot { bot }),
            ToHost::NewThread { project_id, agent } if project_id.as_deref().is_none_or(|id| state.project(id).is_some()) && agent.as_deref().is_none_or(|id| state.connection(id).is_some()) => commands.push(HostCmd::NewThread { project_id, agent }),
            ToHost::AnswerQuestion { thread, title, text } if own(&thread) && title.len() <= 4000 && text.as_ref().is_none_or(|t| t.len() <= proto::MAX_TEXT) => commands.push(HostCmd::AnswerQuestion { thread, title, text }),
            ToHost::SwitchAgent { thread, connection } if own(&thread) && state.connection(&connection).is_some() => commands.push(HostCmd::SwitchAgent { thread, connection }),
            _ => {} // about a thread that is not this device's, or too big: ignored
        }
    }
}

// Anchor the two clocks once so identical turns produce identical metadata on every frame.
fn run_started_ms(start: Instant) -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    static ANCHOR: std::sync::OnceLock<(Instant, SystemTime)> = std::sync::OnceLock::new();
    let (mono, wall) = *ANCHOR.get_or_init(|| (Instant::now(), SystemTime::now()));
    let time = if start < mono { wall - (mono - start) } else { wall + (start - mono) };
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// What the host lists: its own conversations, newest first. `branch` is the git branch the host shows
/// for the thread in front.
pub fn metas(state: &State, branch: Option<&str>) -> Vec<ThreadMeta> {
    state
        .threads
        .iter()
        .rev()
        .filter(|t| t.remote.is_none() && (!t.start || t.offered))
        .take(MAX_THREADS)
        .map(|t| {
            let connection = state.connection(&t.connection);
            ThreadMeta {
                id: t.id.clone(),
                title: t.title.clone(),
                project: t.project.as_deref().and_then(|p| state.project(p)).map(|p| p.name.clone()),
                agent: connection.map(|c| c.name.clone()).unwrap_or_default(),
                live: t.live,
                busy: t.busy,
                run_started_ms: None, queued: 0, operation: None,
                pending_approvals: if t.live && t.busy {
                    t.items.iter().rev().take_while(|item| !matches!(item, crate::model::Item::User(_)))
                        .filter(|item| matches!(item, crate::model::Item::Permission { answer: None, .. })).count()
                } else { 0 },
                connecting: t.connecting,
                project_id: t.project.clone(),
                parent: t.parent.clone(),
                bot: t.bot_id.clone(),
                working_bots: state.bot.profiles.iter().filter(|b| state.bot_working_in(&t.id, &b.id)).map(|b| b.id.clone()).collect(),
                branch: branch.filter(|_| state.selected.as_deref() == Some(t.id.as_str())).map(str::to_string),
                connection: t.connection.clone(),
                agent_kind: connection.map(|c| c.agent.clone()).unwrap_or_default(),
                usage: t.usage,
                choices: choices_meta(&t.choices),
                suggestion: if t.busy { None } else { t.suggestion.clone() },
                questions: Vec::new(),
            }
        })
        .collect()
}

/// The agents a viewer may pick from. Only names: the address and token never leave the host.
/// The most a viewer fetches in one file.
const MAX_FETCH: u64 = 20 << 20;

/// Places and names that hold keys, tokens and passwords: not given to a phone, whatever an agent wrote.
fn secret_path(p: &std::path::Path) -> bool {
    let names: Vec<String> = p.components().filter_map(|c| c.as_os_str().to_str()).map(str::to_ascii_lowercase).collect();
    const DIRS: [&str; 10] = [".ssh", ".gnupg", ".aws", ".kube", ".docker", ".azure", "keychains", ".password-store", ".v9", ".config"];
    if names.iter().any(|n| DIRS.contains(&n.as_str())) {
        return true;
    }
    let file = names.last().map(String::as_str).unwrap_or("");
    file.starts_with(".env") || file.starts_with("id_rsa") || file.starts_with("id_ed25519") || file.starts_with("id_ecdsa")
        || [".pem", ".key", ".p12", ".pfx", ".keychain", ".kdbx", ".mobileprovision"].iter().any(|e| file.ends_with(e))
        || ["credentials", "secrets.json", "token", "tokens.json", "account.json"].contains(&file)
}

pub fn agent_metas(state: &State) -> Vec<AgentMeta> {
    state.connections.iter().map(|c| AgentMeta { id: c.id.clone(), name: c.name.clone(), agent: c.agent.clone() }).collect()
}

pub fn bot_metas(state: &State) -> Vec<BotMeta> {
    state.bot.profiles.iter().filter(|b| !b.name.trim().is_empty()).map(|b| BotMeta {
        id: b.id.clone(),
        name: b.name.trim().to_string(),
        avatar: b.avatar.min(19),
        working: state.threads.iter().any(|t| t.bot_id.as_deref() == Some(b.id.as_str()) && (t.busy || t.connecting)),
        thread: state.bot_thread(&b.id),
    }).collect()
}

pub fn project_metas(state: &State) -> Vec<ProjectMeta> {
    state.projects.iter().map(|p| ProjectMeta { id: p.id.clone(), name: p.name.clone(), pinned: p.pinned }).collect()
}

fn choice_meta(c: &acp::Choice) -> ChoiceMeta {
    ChoiceMeta {
        current: c.current.clone(),
        config: match &c.via {
            acp::Via::Config(id) => Some(id.clone()),
            acp::Via::Method => None,
        },
        options: c.options.iter().map(|o| OptionMeta { value: o.value.clone(), name: o.name.clone(), description: o.description.clone(), credits: o.credits }).collect(),
    }
}

fn choices_meta(c: &acp::Choices) -> ChoicesMeta {
    ChoicesMeta { mode: c.mode.as_ref().map(choice_meta), model: c.model.as_ref().map(choice_meta), effort: c.effort.as_ref().map(choice_meta) }
}

fn choice_of(c: &ChoiceMeta) -> acp::Choice {
    acp::Choice {
        via: c.config.clone().map_or(acp::Via::Method, acp::Via::Config),
        current: c.current.clone(),
        options: c.options.iter().map(|o| acp::ChoiceOption { credits: o.credits, value: o.value.clone(), name: o.name.clone(), description: o.description.clone() }).collect(),
    }
}

fn choices_of(c: &ChoicesMeta) -> acp::Choices {
    acp::Choices { mode: c.mode.as_ref().map(choice_of), model: c.model.as_ref().map(choice_of), effort: c.effort.as_ref().map(choice_of) }
}

/// What a viewer knows of the host's projects, by device (for the sidebar).
impl Manager {
    pub fn remote_projects(&self, device: &str) -> Vec<ProjectMeta> {
        self.viewers.iter().find(|v| v.peer.id == device).map(|v| v.projects.clone()).unwrap_or_default()
    }
}

fn send<T: serde::Serialize>(channel: &mut Channel, message: &T) {
    if let Ok(text) = serde_json::to_string(message) {
        channel.send(&text);
    }
}

fn own_thread(state: &State) -> Option<String> {
    state.threads.iter().rev().find(|t| t.remote.is_none() && state.visible_thread(t)).map(|t| t.id.clone())
}

/// Takes the copies of `device`'s threads out of the state.
pub fn remove_mirrors(state: &mut State, device: &str) {
    let prefix = format!("remote:{device}:");
    let selected_here = state.selected.as_deref().is_some_and(|s| s.starts_with(&prefix));
    state.threads.retain(|t| !t.id.starts_with(&prefix));
    if selected_here {
        state.selected = own_thread(state);
    }
}

#[cfg(test)]
mod tests;

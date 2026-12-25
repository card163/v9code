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
use super::proto::{self, ChoiceMeta, ChoicesMeta, OptionMeta, ProjectMeta, ThreadMeta, ToHost, ToViewer};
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
    Send(String),
    Cancel,
    Answer { req: String, option: Option<String> },
    Choose { kind: String, value: String },
}

/// What the host has to do for a controlling device. The thread is one of the host's own.
#[derive(Debug, Clone, PartialEq)]
pub enum HostCmd {
    Send { thread: String, text: String },
    Cancel { thread: String },
    Answer { thread: String, req: String, option: Option<String> },
    /// What the controlling device has typed in its box for the thread (empty: nothing).
    Draft { thread: String, text: String },
    /// Picks a mode, model or effort (`kind`: `mode`, `model`, `effort`).
    Choose { thread: String, kind: String, value: String },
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
}

struct Host {
    peer: Peer,
    channel: Channel,
    status: Status,
    greeted: bool,
    metas: Vec<ThreadMeta>,
    projects: Vec<ProjectMeta>,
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
fn stun_servers(base: &str, token: &str) -> Vec<String> {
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
        self.close_viewer(&peer.id, state);
        let bound = Bound { tunnel: tunnel.to_string(), controller: link.device.clone(), controlled: peer.id.clone() };
        let pipe = pipe::open(&link.base, &link.token, tunnel, link.repaint.clone());
        let channel = with_direct(Channel::controller(pipe, link.me.clone(), peer.key, bound).map_err(|e| e.to_string())?, link);
        self.viewers.push(Viewer { peer, channel, hello_as: link.name.clone(), status: Status::Connecting, mirrors: HashMap::new(), watching: None, host_version: 0, projects: Vec::new(), draft_sent: None, draft_at: None });
        Ok(())
    }

    /// Ends the session and removes the copies of that device's threads.
    pub fn close_viewer(&mut self, device: &str, state: &mut State) {
        if let Some(i) = self.viewers.iter().position(|v| v.peer.id == device) {
            let mut viewer = self.viewers.remove(i);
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
                        Err(_) => viewer.status = Status::Closed(crate::i18n::tr("The other device sent something this version does not understand").to_string()),
                    },
                    Event::Direct(_) => {}
                    Event::Closed(reason) => {
                        viewer.status = Status::Closed(reason);
                        remove_mirrors(state, &viewer.peer.id);
                        viewer.mirrors.clear();
                    }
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
                let message = match &op.what {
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
        self.hosts.retain(|h| !(h.peer.id == device && matches!(h.status, Status::Closed(_))));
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
        self.close_host(&peer.id);
        let pipe = pipe::open(&link.base, &link.token, tunnel, link.repaint.clone());
        let bound = Bound { tunnel: tunnel.to_string(), controller: peer.id.clone(), controlled: link.device.clone() };
        let channel = with_direct(Channel::controlled(pipe, link.me.clone(), peer.key, bound), link);
        self.hosts.push(Host { peer, channel, status: Status::Connecting, greeted: false, metas: Vec::new(), projects: Vec::new(), watches: HashMap::new(), name_as: link.name.clone() });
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
            if host.status != Status::Live || !host.greeted {
                continue;
            }
            let (metas, projects) = (metas(state, branch), project_metas(state));
            if metas != host.metas || projects != host.projects {
                send(&mut host.channel, &ToViewer::Threads { threads: metas.clone(), projects: projects.clone() });
                host.metas = metas;
                host.projects = projects;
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
            ToViewer::Welcome { version, name, threads, projects } => {
                self.host_version = version;
                if !name.is_empty() {
                    self.peer.name = name;
                }
                self.projects = projects;
                self.upsert(threads, state);
            }
            ToViewer::Threads { threads, projects } => {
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
            ToViewer::Bye { reason } => {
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
            self.mirrors.insert(meta.id.clone(), mirror.clone());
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
                remote.view = RemoteView { project_id: meta.project_id, project: meta.project, branch: meta.branch, agent: meta.agent, agent_kind: meta.agent_kind };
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
        let own = |thread: &str| state.thread(thread).is_some_and(|t| t.remote.is_none() && !t.start);
        match message {
            ToHost::Hello { name, .. } => {
                if !name.is_empty() {
                    self.peer.name = name;
                }
                if !self.greeted {
                    self.greeted = true;
                    self.metas = metas(state, branch);
                    self.projects = project_metas(state);
                    send(&mut self.channel, &ToViewer::Welcome { version: proto::VERSION, name: self.name_as.clone(), threads: self.metas.clone(), projects: self.projects.clone() });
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
            ToHost::Send { thread, text } if own(&thread) && !text.trim().is_empty() && text.len() <= proto::MAX_TEXT => commands.push(HostCmd::Send { thread, text }),
            ToHost::Cancel { thread } if own(&thread) => commands.push(HostCmd::Cancel { thread }),
            ToHost::Choose { thread, kind, value } if own(&thread) && matches!(kind.as_str(), "mode" | "model" | "effort") && value.len() <= 256 => commands.push(HostCmd::Choose { thread, kind, value }),
            ToHost::Draft { thread, text } if own(&thread) && text.len() <= proto::MAX_TEXT => commands.push(HostCmd::Draft { thread, text }),
            ToHost::Answer { thread, req, option } if own(&thread) => commands.push(HostCmd::Answer { thread, req, option }),
            _ => {} // about a thread that is not this device's, or too big: ignored
        }
    }
}

/// What the host lists: its own conversations, newest first. `branch` is the git branch the host shows
/// for the thread in front.
pub fn metas(state: &State, branch: Option<&str>) -> Vec<ThreadMeta> {
    state
        .threads
        .iter()
        .rev()
        .filter(|t| t.remote.is_none() && !t.start)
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
                connecting: t.connecting,
                project_id: t.project.clone(),
                parent: t.parent.clone(),
                branch: branch.filter(|_| state.selected.as_deref() == Some(t.id.as_str())).map(str::to_string),
                agent_kind: connection.map(|c| c.agent.clone()).unwrap_or_default(),
                usage: t.usage,
                choices: choices_meta(&t.choices),
            }
        })
        .collect()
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
    state.threads.iter().rev().find(|t| t.remote.is_none()).map(|t| t.id.clone())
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

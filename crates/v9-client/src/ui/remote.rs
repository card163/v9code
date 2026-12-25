//! Controlling another device, and being controlled, in the window: starting a session (with the safety
//! code the first time), the dialog that asks before this computer is controlled, the "Remote" part of the
//! sidebar, and carrying out what a controlling device asks for.

use std::sync::mpsc::{channel, Receiver, Sender};

use super::*;
use crate::account::{Device, Incoming, Trust};
use crate::remote::manager::{HostCmd, Link, Op, OpKind, Peer, Status};
use crate::remote::secure::{parse_public, safety_code};
use crate::remote::{create_tunnel, Created};

/// Controlling a device waits for the user to compare the safety code with the other screen.
pub(super) struct Pairing {
    pub(super) device: Device,
    pub(super) key: [u8; 32],
    pub(super) code: String,
    /// The platform lists another key than the one that was compared before.
    pub(super) changed: bool,
}

/// Another device asks to control this computer.
pub(super) struct Prompt {
    pub(super) incoming: Incoming,
    pub(super) key: [u8; 32],
    /// The code to compare, when this device's key was not compared before.
    pub(super) code: Option<String>,
    pub(super) changed: bool,
    pub(super) always: bool,
}

/// What the thread that asked the platform for a tunnel found.
pub(super) struct Started {
    pub(super) device: Device,
    pub(super) key: [u8; 32],
    pub(super) result: Result<Created, String>,
}

pub(super) struct RemoteUi {
    pub(super) prompts: Vec<Prompt>,
    pub(super) pairing: Vec<Pairing>,
    started: (Sender<Started>, Receiver<Started>),
    /// Why the last attempt to control a device failed.
    pub(super) error: Option<String>,
    /// A controlling device is typing in this computer's box: the thread, and what the user had typed here
    /// (given back when it stops).
    pub(super) typing: Option<(String, String)>,
    /// The last state seen of each session (`host:<device>`, `view:<device>`), to tell what changed.
    seen: std::collections::HashMap<String, &'static str>,
}

impl Default for RemoteUi {
    fn default() -> Self {
        RemoteUi { prompts: Vec::new(), pairing: Vec::new(), started: channel(), error: None, typing: None, seen: Default::default() }
    }
}

impl App {
    /// Routes the commands of the copies of remote threads to the other device, instead of to a local agent.
    pub(super) fn install_remote(&self, repaint: Arc<dyn Fn() + Send + Sync>) {
        let (mirrors, ops) = self.remote.routes();
        self.backend.set_intercept(move |cmd| {
            let Some(thread) = cmd.thread() else { return false };
            if !mirrors.lock().is_ok_and(|set| set.contains(thread)) {
                return false;
            }
            // what the other device can do for us; the rest (terminals, checkpoints …) is not offered yet
            let what = match cmd {
                Cmd::Prompt { text, .. } => Some(OpKind::Send(text.clone())),
                Cmd::Cancel { .. } => Some(OpKind::Cancel),
                Cmd::Answer { req, option, .. } => Some(OpKind::Answer { req: req.clone(), option: option.clone() }),
                Cmd::SetChoice { kind, value, .. } => Some(OpKind::Choose {
                    kind: match kind {
                        v9_core::acp::ChoiceKind::Mode => "mode",
                        v9_core::acp::ChoiceKind::Model => "model",
                        v9_core::acp::ChoiceKind::Effort => "effort",
                    }
                    .to_string(),
                    value: value.clone(),
                }),
                _ => None,
            };
            if let Some(what) = what {
                let _ = ops.send(Op { mirror: thread.to_string(), what });
                repaint();
            }
            true
        });
    }

    /// What a session needs to know about this device.
    fn remote_link(&self) -> Option<Link> {
        let session = self.account.session()?;
        Some(Link { base: session.base, token: session.token, me: self.account.identity().clone(), device: session.device, name: self.account.device_name().to_string(), repaint: session.repaint })
    }

    /// Every frame.
    pub(super) fn tend_remote(&mut self, ctx: &egui::Context) {
        if !self.account.is_signed_in() {
            self.remote_ui.prompts.clear();
            self.remote_ui.pairing.clear();
            for info in self.remote.viewers() {
                self.remote.close_viewer(&info.device, &mut self.state);
                self.remote.dismiss(&info.device);
            }
            for info in self.remote.hosts() {
                self.remote.close_host(&info.device);
                self.remote.dismiss(&info.device);
            }
            return;
        }
        for request in self.account.take_incoming() {
            self.on_incoming(request);
        }
        while let Ok(started) = self.remote_ui.started.1.try_recv() {
            self.on_started(started);
        }
        self.remote.tick_viewers(&mut self.state);
        let selected = self.state.selected.clone();
        if self.remote.viewer_typing(selected.as_deref(), &self.draft.text) {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        if self.remote_ui.typing.is_some() && !self.remote.hosts().iter().any(|h| h.status == Status::Live) {
            self.end_remote_typing();
        }
        let branch = self.scm.branch();
        let commands = self.remote.tick_hosts(&self.state, branch.as_deref());
        for command in commands {
            self.carry_out(command);
        }
        self.note_sessions();
        if !self.remote.viewers().is_empty() || !self.remote.hosts().is_empty() {
            // the conversations are compared a few times a second, also when nothing else wakes the window
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    /// Puts what happened to the sessions in the notification list: another computer took over this one,
    /// or let go, or a session this computer had ended.
    pub(super) fn note_sessions(&mut self) {
        let word = |s: &Status| match s {
            Status::Connecting => "connecting",
            Status::Live => "live",
            Status::Closed(_) => "closed",
        };
        let mut now: Vec<(String, &'static str, String, Option<String>)> = Vec::new();
        for info in self.remote.hosts() {
            let reason = if let Status::Closed(r) = &info.status { Some(r.clone()) } else { None };
            now.push((format!("host:{}", info.device), word(&info.status), info.name, reason));
        }
        for info in self.remote.viewers() {
            let reason = if let Status::Closed(r) = &info.status { Some(r.clone()) } else { None };
            now.push((format!("view:{}", info.device), word(&info.status), info.name, reason));
        }
        for (key, state, name, reason) in &now {
            let before = self.remote_ui.seen.insert(key.clone(), state);
            if before == Some(*state) {
                continue;
            }
            let hosted = key.starts_with("host:");
            match (hosted, *state, before) {
                (true, "live", _) => self.push_notice(None, None, trf("{} started controlling this computer", &[name])),
                (true, "closed", Some("live")) => self.push_notice(None, None, trf("{} stopped controlling this computer", &[name])),
                (false, "closed", Some("live" | "connecting")) => self.push_notice(None, None, trf("Control of {} ended: {}", &[name, reason.as_deref().unwrap_or_default()])),
                _ => {}
            }
        }
        // a session that is gone (dismissed, or ended by the user here) is forgotten
        self.remote_ui.seen.retain(|key, _| now.iter().any(|(k, ..)| k == key));
    }

    // ------------------------------------------------------- controlling

    /// The user asks to control `device`: after the safety code the first time, at once when its key was compared.
    pub(super) fn start_control(&mut self, device: &Device) {
        self.remote_ui.error = None;
        if self.remote.hosts().iter().any(|h| h.device == device.id && !matches!(h.status, Status::Closed(_))) {
            self.remote_ui.error = Some(tr("That computer is controlling this one. Wait until it stops.").to_string());
            return;
        }
        let Some(key_text) = device.public_key.clone() else {
            self.remote_ui.error = Some(tr("Both devices need the current version of the app to be controlled remotely").to_string());
            return;
        };
        let Some(key) = parse_public(&key_text) else {
            self.remote_ui.error = Some(tr("The platform sent an answer this version does not understand").to_string());
            return;
        };
        match self.account.trust(&device.id, &key_text) {
            Trust::Pinned { .. } => self.begin_tunnel(device.clone(), key),
            trust => {
                let code = safety_code(&self.account.identity().public_bytes(), &key);
                self.remote_ui.pairing.push(Pairing { device: device.clone(), key, code, changed: trust == Trust::Changed });
            }
        }
    }

    fn begin_tunnel(&mut self, device: Device, key: [u8; 32]) {
        let Some(session) = self.account.session() else { return };
        let tx = self.remote_ui.started.0.clone();
        std::thread::spawn(move || {
            let result = create_tunnel(&session.base, &session.token, &device.id, "acp");
            let _ = tx.send(Started { device, key, result });
            (session.repaint)();
        });
    }

    fn on_started(&mut self, started: Started) {
        let Started { device, key, result } = started;
        let created = match result {
            Ok(created) => created,
            Err(e) => {
                self.remote_ui.error = Some(e);
                return;
            }
        };
        // the platform must still list the key that was compared
        if parse_public(&created.peer_public_key) != Some(key) {
            self.remote_ui.error = Some(tr("The encryption key of that device changed. Connect again to compare the safety code.").to_string());
            return;
        }
        let Some(link) = self.remote_link() else { return };
        let peer = Peer { id: device.id.clone(), name: device.name.clone(), key };
        match self.remote.open_viewer(&link, peer, &created.tunnel, &mut self.state) {
            Ok(()) => {
                // the new session is in the devices sidebar
                self.settings_open = false;
                self.source_sidebar = false;
                self.devices_sidebar = true;
                self.state.code_mode = false;
                self.show_sidebar();
            }
            Err(e) => self.remote_ui.error = Some(e),
        }
    }

    // -------------------------------------------------------- controlled

    pub(super) fn on_incoming(&mut self, incoming: Incoming) {
        let Some(key) = parse_public(&incoming.from_public_key) else {
            self.reject_tunnel(&incoming.tunnel);
            return;
        };
        let trust = self.account.trust(&incoming.from, &incoming.from_public_key);
        if trust == (Trust::Pinned { always_allow: true }) {
            self.accept_incoming(&incoming, key, false);
            return;
        }
        let compared = matches!(trust, Trust::Pinned { .. });
        let code = (!compared).then(|| safety_code(&self.account.identity().public_bytes(), &key));
        self.remote_ui.prompts.push(Prompt { incoming, key, code, changed: trust == Trust::Changed, always: false });
    }

    fn accept_incoming(&mut self, incoming: &Incoming, key: [u8; 32], always: bool) {
        let Some(link) = self.remote_link() else { return };
        // allowing after the code was compared is what makes the key trusted
        self.account.pin(&incoming.from, &incoming.from_name, &incoming.from_public_key);
        if always {
            self.account.set_always_allow(&incoming.from, true);
        }
        self.remote.open_host(&link, Peer { id: incoming.from.clone(), name: incoming.from_name.clone(), key }, &incoming.tunnel);
    }

    fn reject_tunnel(&self, tunnel: &str) {
        let Some(session) = self.account.session() else { return };
        let path = format!("/api/tunnels/{tunnel}/reject");
        std::thread::spawn(move || {
            let _ = crate::account::request(&session.base, "POST", &path, Some(&session.token), None);
        });
    }

    /// The controlling device types: its text shows in this computer's box, live, on that thread. What the user
    /// had typed here waits until it stops.
    fn on_remote_typing(&mut self, thread: &str, text: String) {
        if text.is_empty() {
            self.end_remote_typing();
            return;
        }
        if self.state.thread(thread).is_none_or(|t| t.remote.is_some()) {
            return;
        }
        let first = match &mut self.remote_ui.typing {
            Some((on, _)) => std::mem::replace(on, thread.to_string()) != thread,
            None => {
                let stash = std::mem::take(&mut self.draft.text);
                self.remote_ui.typing = Some((thread.to_string(), stash));
                true
            }
        };
        if first {
            self.apply(Action::Select(thread.to_string()));
        }
        self.draft.text = text;
    }

    /// The controlling device stopped typing (sent, cleared or left): the box has what it had before.
    pub(super) fn end_remote_typing(&mut self) {
        if let Some((_, stash)) = self.remote_ui.typing.take() {
            self.draft.text = stash;
        }
    }

    /// Does what a controlling device asked for, the way the user would have done it here.
    pub(super) fn carry_out(&mut self, command: HostCmd) {
        match command {
            HostCmd::Draft { thread, text } => self.on_remote_typing(&thread, text),
            HostCmd::Choose { thread, kind, value } => {
                use v9_core::acp::ChoiceKind;
                let kind = match kind.as_str() {
                    "mode" => ChoiceKind::Mode,
                    "model" => ChoiceKind::Model,
                    _ => ChoiceKind::Effort,
                };
                // the way to set it is the host's own: the viewer only names the value, and only one that is offered
                let via = self.state.thread(&thread).and_then(|t| t.choices.get(kind)).filter(|c| c.options.iter().any(|o| o.value == value)).map(|c| c.via.clone());
                if let Some(via) = via {
                    self.apply(Action::SetChoice { thread, kind, via, value });
                }
            }
            HostCmd::Send { thread, text } => {
                self.end_remote_typing();
                // the box is borrowed for the message and given back, like for a queued one
                let files = std::mem::take(&mut self.draft.files);
                let images = std::mem::take(&mut self.draft.images);
                let snippets = std::mem::take(&mut self.draft.snippets);
                let saved = std::mem::replace(&mut self.draft.text, text);
                self.send(&thread);
                self.draft.text = saved;
                self.draft.files = files;
                self.draft.images = images;
                self.draft.snippets = snippets;
            }
            HostCmd::Cancel { thread } => self.apply(Action::Stop(thread)),
            HostCmd::Answer { thread, req, option } => {
                let label = self
                    .state
                    .thread(&thread)
                    .and_then(|t| {
                        t.items.iter().find_map(|i| match i {
                            Item::Permission { req: r, options, .. } if *r == req => Some(options.iter().find(|o| Some(&o.id) == option.as_ref()).map(|o| o.name.clone())),
                            _ => None,
                        })
                    })
                    .flatten()
                    .unwrap_or_else(|| tr("Declined").to_string());
                self.apply(Action::Answer { thread, req, option, label });
            }
        }
    }

    // ----------------------------------------------------------- dialogs

    /// The dialogs: comparing the safety code before controlling, and the question before being controlled.
    pub(super) fn remote_dialogs(&mut self, ctx: &egui::Context) {
        let p = palette_of(ctx);
        if let Some(pairing) = self.remote_ui.pairing.first() {
            let (name, code, changed) = (pairing.device.name.clone(), pairing.code.clone(), pairing.changed);
            let mut answer = None;
            let closed = remote_window(ctx, "remote_pairing", &p, &trf("Control {}", &[&name]), |ui| {
                if changed {
                    warning_box(ui, tr("The encryption key of this device is not the one you compared before. Someone may be interfering, or the app was reinstalled there."));
                    ui.add_space(12.0);
                }
                safety_block(ui, &p, &code, tr("Open V9 Code on that device: it asks whether to allow this. Check that it shows the same code, and only then continue."));
                ui.add_space(18.0);
                dialog_buttons(ui, &p, tr("The codes match"), true, tr("Cancel"), &mut answer);
            });
            if closed && answer.is_none() {
                answer = Some(false);
            }
            match answer {
                Some(true) => {
                    let pairing = self.remote_ui.pairing.remove(0);
                    self.account.pin(&pairing.device.id, &pairing.device.name, pairing.device.public_key.as_deref().unwrap_or(""));
                    self.begin_tunnel(pairing.device, pairing.key);
                }
                Some(false) => {
                    self.remote_ui.pairing.remove(0);
                }
                None => {}
            }
            return;
        }
        let Some(prompt) = self.remote_ui.prompts.first_mut() else { return };
        let (name, code, changed) = (prompt.incoming.from_name.clone(), prompt.code.clone(), prompt.changed);
        let mut always = prompt.always;
        let mut answer = None;
        let closed = remote_window(ctx, "remote_prompt", &p, &trf("{} wants to control this computer", &[&name]), |ui| {
            ui.label(RichText::new(tr("It will be able to read and send your conversations, and to answer what your agents ask permission for. Allow only if this is you.")).size(13.0).color(p.weak));
            ui.add_space(14.0);
            if changed {
                warning_box(ui, tr("The encryption key of this device is not the one you compared before. Someone may be interfering, or the app was reinstalled there."));
                ui.add_space(12.0);
            }
            if let Some(code) = &code {
                safety_block(ui, &p, code, tr("Check that the other device shows the same code before you allow."));
                ui.add_space(14.0);
            }
            ui.checkbox(&mut always, tr("Always allow this device without asking"));
            ui.add_space(18.0);
            let label = if code.is_some() { tr("The codes match, allow") } else { tr("Allow") };
            dialog_buttons(ui, &p, label, true, tr("Decline"), &mut answer);
        });
        if closed && answer.is_none() {
            answer = Some(false);
        }
        if let Some(first) = self.remote_ui.prompts.first_mut() {
            first.always = always;
        }
        match answer {
            Some(true) => {
                let prompt = self.remote_ui.prompts.remove(0);
                self.accept_incoming(&prompt.incoming, prompt.key, prompt.always);
            }
            Some(false) => {
                let prompt = self.remote_ui.prompts.remove(0);
                self.reject_tunnel(&prompt.incoming.tunnel);
            }
            None => {}
        }
    }

    // ----------------------------------------------------------- sidebar

    /// The sidebar of the devices mode: the search box, a card for each of the user's other computers, and under
    /// the card of the one that is being controlled, its threads.
    pub(super) fn devices_body(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette) {
        self.search_box(ui, p);
        ui.add_space(8.0);
        let needle = self.draft.search.trim().to_lowercase();
        let selected_id = self.state.selected.clone();
        let mut start: Option<Device> = None;
        let mut end: Option<String> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| {
            if !self.account.is_signed_in() {
                ui.label(RichText::new(tr("Sign in to see and control your other computers.")).color(p.weak));
                ui.add_space(8.0);
                if widgets::dialog_button(ui, tr("Sign in"), true).clicked() {
                    self.open_settings_page("Account");
                }
                return;
            }
            if let Some(error) = self.remote_ui.error.clone() {
                ui.label(RichText::new(error).small().color(ERROR_RED));
                ui.add_space(6.0);
            }
            // only the desktop app can be controlled: not a browser page, and not this computer
            let devices: Vec<Device> = self.account.devices().iter().filter(|d| d.kind == "client" && d.id != self.account.device_id()).cloned().collect();
            if devices.is_empty() {
                ui.label(RichText::new(tr("No other computers yet. Sign in with this account in V9 Code on another computer.")).color(p.weak));
                return;
            }
            let sessions = self.remote.viewers();
            let controllers: Vec<String> = self.remote.hosts().into_iter().filter(|h| !matches!(h.status, Status::Closed(_))).map(|h| h.device).collect();
            ui.spacing_mut().item_spacing.y = 8.0;
            for device in &devices {
                let session = sessions.iter().find(|s| s.device == device.id);
                let state = match session.map(|s| &s.status) {
                    Some(Status::Live) => CardState::Live,
                    Some(Status::Connecting) => CardState::Connecting,
                    Some(Status::Closed(reason)) => CardState::Closed(reason.clone()),
                    None if controllers.contains(&device.id) => CardState::ControlsMe,
                    None if !device.online => CardState::Offline,
                    None if !device.allow_remote => CardState::Locked,
                    None => CardState::Ready,
                };
                match device_card(ui, p, device, &state, session.is_some_and(|s| s.direct)) {
                    CardHit::Open => start = Some(device.clone()),
                    CardHit::End => end = Some(device.id.clone()),
                    CardHit::None => {}
                }
                if state == CardState::Live {
                    // top-level threads only: the sub-threads are listed under their parent, as on the device
                    let threads: Vec<_> = self.state.threads.iter().filter(|t| t.parent.is_none() && t.remote.as_ref().is_some_and(|r| r.device == device.id) && (needle.is_empty() || t.title.to_lowercase().contains(&needle))).rev().collect();
                    if threads.is_empty() {
                        ui.label(RichText::new(tr("No threads on that device")).small().color(p.weak));
                    } else {
                        // the device's projects as its own sidebar has them (pinned first), a folder row each; the rest below
                        let mut projects = self.remote.remote_projects(&device.id);
                        projects.sort_by_key(|p| !p.pinned);
                        let mut groups: Vec<(Option<String>, Vec<&crate::model::Thread>)> = projects.iter().map(|pr| (Some(pr.name.clone()), threads.iter().copied().filter(|t| t.remote.as_ref().and_then(|r| r.view.project_id.as_deref()) == Some(pr.id.as_str())).collect())).collect();
                        groups.push((None, threads.iter().copied().filter(|t| t.remote.as_ref().is_none_or(|r| r.view.project_id.as_deref().is_none_or(|id| !projects.iter().any(|pr| pr.id == id)))).collect()));
                        for (name, group) in groups.into_iter().filter(|(_, g)| !g.is_empty()) {
                            ui.add_space(4.0);
                            let label = name.unwrap_or_else(|| tr("No project").to_string());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                                icons::paint(ui.painter(), Icon::Folder, r, p.weak);
                                ui.label(RichText::new(label).small().color(p.weak));
                            });
                            super::sidebar::thread_rows(ui, &group, &self.state, &needle, actions, selected_id.as_deref(), p);
                        }
                    }
                }
            }
        });
        if let Some(device) = start {
            self.start_control(&device);
        }
        if let Some(id) = end {
            self.remote.close_viewer(&id, &mut self.state);
            self.remote.dismiss(&id);
        }
    }

    /// In the status bar: this computer is being controlled, or is controlling another, with a way to stop it.
    pub(super) fn status_remote(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        // right to left: the sessions this computer controls come last
        let mut rows: Vec<(String, String, bool)> = Vec::new();
        for info in self.remote.hosts() {
            let text = match &info.status {
                Status::Live if info.direct => trf("Controlled by {} · direct", &[&info.name]),
                Status::Live => trf("Controlled by {}", &[&info.name]),
                Status::Connecting => trf("{} is connecting…", &[&info.name]),
                Status::Closed(_) => {
                    self.remote.dismiss(&info.device);
                    continue;
                }
            };
            rows.push((info.device, text, true));
        }
        for info in self.remote.viewers() {
            let text = match &info.status {
                Status::Live if info.direct => trf("Controlling {} · direct", &[&info.name]),
                Status::Live => trf("Controlling {}", &[&info.name]),
                Status::Connecting => trf("Connecting to {}…", &[&info.name]),
                // the device's card says why it ended
                Status::Closed(_) => continue,
            };
            rows.push((info.device, text, false));
        }
        for (device, text, hosted) in rows {
            let galley = ui.painter().layout_no_wrap(text, egui::FontId::proportional(ui.text_style_height(&egui::TextStyle::Small)), p.weak);
            let (rect, r) = ui.allocate_exact_size(egui::vec2(galley.size().x + 13.0, 20.0), egui::Sense::click());
            let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Click to disconnect"));
            ui.painter().circle_filled(egui::pos2(rect.left() + 3.0, rect.center().y), 3.0, p.ok);
            ui.painter().galley(egui::pos2(rect.left() + 13.0, rect.center().y - galley.size().y / 2.0), galley, p.weak);
            if r.clicked() {
                if hosted {
                    self.remote.close_host(&device);
                } else {
                    self.remote.close_viewer(&device, &mut self.state);
                    self.remote.dismiss(&device);
                }
            }
        }
    }
}

const ERROR_RED: egui::Color32 = egui::Color32::from_rgb(214, 96, 96);

/// A centred dialog over a dimmed window, like the project dialog: the title with a cross at the right
/// (the cross, like Escape on the scrim, is the "no" of the dialog), then the content. The spacing between
/// things is set by the content, not by the line gap.
fn remote_window(ctx: &egui::Context, id: &str, p: &theme::Palette, title: &str, content: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut no = widgets::scrim(ctx, id);
    egui::Window::new(id)
        .order(egui::Order::Foreground)
        .title_bar(false)
        .frame(egui::Frame::window(&ctx.global_style()).corner_radius(16).inner_margin(Margin::same(20)))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([460.0, 0.0])
        .show(ctx, |ui| {
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                ui.style_mut().text_styles.insert(style, egui::FontId::proportional(14.0));
            }
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            super::dialogs::project_dialog_title(ui, p, title, &mut no);
            ui.add_space(14.0);
            content(ui);
        });
    no
}

/// The buttons at the bottom right: the one that goes on is the rightmost.
fn dialog_buttons(ui: &mut egui::Ui, p: &theme::Palette, yes: &str, enabled: bool, no: &str, answer: &mut Option<bool>) {
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let text = RichText::new(yes).size(13.0).bold().color(egui::Color32::WHITE);
        let go = ui.add_enabled(enabled, egui::Button::new(text).fill(p.accent).stroke(egui::Stroke::NONE).corner_radius(8).min_size(egui::vec2(0.0, 28.0)));
        if go.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            *answer = Some(true);
        }
        if widgets::dialog_button(ui, no, true).clicked() {
            *answer = Some(false);
        }
    });
}

/// A red-edged note for what must not be skipped.
fn warning_box(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new().fill(ERROR_RED.gamma_multiply(0.12)).stroke(egui::Stroke::new(1.0, ERROR_RED.gamma_multiply(0.55))).corner_radius(10).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).size(13.0).color(ERROR_RED));
    });
}

/// The safety code in large letters, and what to do with it.
fn safety_block(ui: &mut egui::Ui, p: &theme::Palette, code: &str, hint: &str) {
    ui.label(RichText::new(tr("Safety code")).size(13.0).bold());
    ui.add_space(8.0);
    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(14, 14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        // eight groups, in two lines
        let groups: Vec<&str> = code.split(' ').collect();
        for line in groups.chunks(4) {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(line.join("   ")).monospace().size(20.0).strong());
            });
        }
    });
    ui.add_space(10.0);
    ui.label(RichText::new(hint).size(13.0).color(p.weak));
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CardState {
    Offline,
    /// Online, but remote control is off there.
    Locked,
    Ready,
    Connecting,
    Live,
    Closed(String),
    /// That device is controlling this computer: it cannot be controlled back until it lets go.
    ControlsMe,
}

enum CardHit {
    None,
    /// The card of a device that can be controlled was clicked.
    Open,
    /// The cross, or the card of a session that ended.
    End,
}

/// The mark of a system: a Mac, Windows, or a plain screen.
pub(super) fn platform_icon(platform: &str) -> Icon {
    match platform.to_ascii_lowercase().as_str() {
        "macos" | "darwin" | "mac" => Icon::Laptop,
        "windows" | "win32" => Icon::Windows,
        _ => Icon::Monitor,
    }
}

fn platform_name(platform: &str) -> String {
    match platform.to_ascii_lowercase().as_str() {
        "macos" | "darwin" | "mac" => "macOS".into(),
        "windows" | "win32" => "Windows".into(),
        "linux" => "Linux".into(),
        other => other.to_string(),
    }
}

/// One computer: its system's mark, name and version, and what can be done with it.
fn device_card(ui: &mut egui::Ui, p: &theme::Palette, device: &Device, state: &CardState, direct: bool) -> CardHit {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::click());
    let clickable = matches!(state, CardState::Ready | CardState::Closed(_));
    let response = if clickable { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response };
    let hovered = clickable && response.hovered();
    let live = matches!(state, CardState::Live | CardState::Connecting);
    ui.painter().rect(rect, 10.0, if hovered { p.bubble } else { p.card }, egui::Stroke::new(if live { 1.5 } else { 1.0 }, if live { p.accent } else { p.line }), egui::StrokeKind::Inside);
    let dim = matches!(state, CardState::Offline | CardState::Locked | CardState::ControlsMe);
    let ink = if dim { p.weak } else { p.text };
    let mark = egui::Rect::from_center_size(egui::pos2(rect.left() + 28.0, rect.center().y), egui::vec2(22.0, 22.0));
    icons::paint(ui.painter(), platform_icon(&device.platform), mark, ink);
    let painter = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.left_top(), egui::pos2(rect.right() - 76.0, rect.bottom())));
    painter.text(egui::pos2(rect.left() + 52.0, rect.center().y - 9.0), egui::Align2::LEFT_CENTER, &device.name, egui::FontId::proportional(14.5), ink);
    let version = if device.app_version.is_empty() { String::new() } else { format!(" · {}", device.app_version) };
    let sub = match state {
        CardState::Closed(reason) => reason.clone(),
        CardState::Locked => tr("Remote control is off on that device").to_string(),
        CardState::ControlsMe => tr("It can be controlled after it stops controlling this computer").to_string(),
        CardState::Live => format!("{}{version} · {}", platform_name(&device.platform), if direct { tr("Direct connection") } else { tr("Through the platform") }),
        _ => format!("{}{version}", platform_name(&device.platform)),
    };
    painter.text(egui::pos2(rect.left() + 52.0, rect.center().y + 9.0), egui::Align2::LEFT_CENTER, sub, egui::FontId::proportional(12.0), if matches!(state, CardState::Closed(_)) { ERROR_RED } else { p.weak });

    // the state on the right
    let (word, color) = match state {
        CardState::Offline | CardState::Locked => (tr("Offline"), p.weak),
        CardState::ControlsMe => (tr("Controlling this computer"), p.accent),
        CardState::Ready => (tr("Online"), ONLINE_GREEN),
        CardState::Connecting => (tr("connecting…"), p.accent),
        CardState::Live => (tr("Connected"), p.accent),
        CardState::Closed(_) => (tr("Ended"), p.weak),
    };
    let right = rect.right() - 12.0;
    let mut hit = CardHit::None;
    if live || matches!(state, CardState::Closed(_)) {
        let cross = egui::Rect::from_center_size(egui::pos2(right - 8.0, rect.center().y), egui::vec2(22.0, 22.0));
        let r = ui.interact(cross, ui.make_persistent_id(("device_end", &device.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Disconnect"));
        icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(cross.center(), egui::vec2(12.0, 12.0)), if r.hovered() { p.text } else { p.weak });
        if r.clicked() {
            hit = CardHit::End;
        }
        ui.painter().text(egui::pos2(cross.left() - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER, word, egui::FontId::proportional(12.0), color);
    } else {
        ui.painter().circle_filled(egui::pos2(right - 2.0, rect.center().y), 3.5, color);
        ui.painter().text(egui::pos2(right - 12.0, rect.center().y), egui::Align2::RIGHT_CENTER, word, egui::FontId::proportional(12.0), color);
    }
    if matches!(hit, CardHit::None) && response.clicked() && matches!(state, CardState::Ready) {
        hit = CardHit::Open;
    }
    if matches!(hit, CardHit::None) && response.clicked() && matches!(state, CardState::Closed(_)) {
        hit = CardHit::End;
    }
    hit
}

const ONLINE_GREEN: egui::Color32 = egui::Color32::from_rgb(52, 168, 83);

//! A tunnel plus the encryption: what the two devices use to talk. Messages in and out are JSON text;
//! on the wire they are Noise frames.
//!
//! The controlling device starts: it sends the handshake's first message as soon as the tunnel is made
//! (the platform keeps early frames for the end that has not connected yet). The controlled device
//! answers when it has the key the platform listed for the caller.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::direct::{self, Direct, Offer, Role};
use super::pipe::{Pipe, PipeEvent};
use super::secure::{self, Binding, Identity, Opening, Session};

/// The last frame the relay carries in one direction: what follows from that end comes straight.
const SWITCH: &[u8] = b"\0v9-switch-to-direct\0";
/// Direct frames that arrive before the relay's last frame has (they are in order again after it).
const MAX_HELD: usize = 4096;

/// How to try a direct connection: what it needs to know, made when it is tried.
#[derive(Clone)]
pub struct Upgrade {
    pub options: Arc<dyn Fn() -> direct::Options + Send + Sync>,
    pub repaint: Arc<dyn Fn() + Send + Sync>,
}

/// Said inside the encrypted channel, so the platform learns none of it.
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Control {
    DirectOffer(Offer),
    DirectAnswer(Offer),
}

/// Which tunnel and which two devices a channel is for (the handshake is bound to them).
#[derive(Clone, Debug)]
pub struct Bound {
    pub tunnel: String,
    pub controller: String,
    pub controlled: String,
}

impl Bound {
    fn binding(&self) -> Binding<'_> {
        Binding { tunnel: &self.tunnel, controller: &self.controller, controlled: &self.controlled }
    }
}

enum Stage {
    /// Controller: the first message is out, the answer is awaited.
    Opening(Box<Opening>),
    /// Controlled: waiting for the caller's first message; only this key is accepted.
    Waiting { expected: [u8; 32] },
    Ready(Session),
    Dead,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// The handshake is done: the other end proved to hold this key.
    Ready([u8; 32]),
    Message(String),
    /// Over, with a reason for a person.
    Closed(String),
    /// The frames now go straight between the devices (true), or the platform carries them (false).
    Direct(bool),
}

pub struct Channel {
    pipe: Pipe,
    me: Identity,
    bound: Bound,
    stage: Stage,
    upgrade: Option<Upgrade>,
    direct: Option<Direct>,
    pub(crate) direct_peer: Option<std::net::SocketAddr>,
    /// This end sends straight (its last relay frame is out).
    out_direct: bool,
    /// The other end does (its last relay frame has come).
    in_direct: bool,
    held: Vec<Vec<u8>>,
    role: Role,
    /// When the last direct attempt failed, and how many times it was tried again since.
    failed_at: Option<std::time::Instant>,
    retries: u8,
}

impl Channel {
    /// The controlling end, for the controlled device whose key is `peer`.
    pub fn controller(pipe: Pipe, me: Identity, peer: [u8; 32], bound: Bound) -> Result<Channel, secure::Error> {
        let (opening, first) = secure::open(&me, &peer, &bound.binding())?;
        pipe.send(first);
        Ok(Channel::new(pipe, me, bound, Stage::Opening(Box::new(opening)), Role::Controller))
    }

    /// The controlled end, for a caller that is to have the key `expected`.
    pub fn controlled(pipe: Pipe, me: Identity, expected: [u8; 32], bound: Bound) -> Channel {
        Channel::new(pipe, me, bound, Stage::Waiting { expected }, Role::Controlled)
    }

    fn new(pipe: Pipe, me: Identity, bound: Bound, stage: Stage, role: Role) -> Channel {
        Channel { pipe, me, bound, stage, upgrade: None, direct: None, direct_peer: None, out_direct: false, in_direct: false, held: Vec::new(), role, failed_at: None, retries: 0 }
    }

    /// Lets the two ends try to find a way around the platform once they are connected.
    pub fn with_direct(mut self, upgrade: Upgrade) -> Channel {
        self.upgrade = Some(upgrade);
        self
    }

    /// Whether the frames go straight between the devices.
    pub fn is_direct(&self) -> bool {
        self.out_direct && self.in_direct
    }

    fn send_frame(&self, frame: Vec<u8>) {
        match (&self.direct, self.out_direct) {
            (Some(direct), true) => direct.send(frame),
            _ => self.pipe.send(frame),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.stage, Stage::Ready(_))
    }

    /// Sends a message; false when the channel is not ready (or ended).
    pub fn send(&mut self, json: &str) -> bool {
        let Stage::Ready(session) = &mut self.stage else { return false };
        match session.seal(json.as_bytes()) {
            Ok(frames) => {
                for frame in frames {
                    self.send_frame(frame);
                }
                true
            }
            Err(_) => false,
        }
    }

    /// Ends the channel; the other end is told.
    pub fn close(&mut self) {
        self.stage = Stage::Dead;
        if let Some(direct) = self.direct.take() {
            direct.close();
        }
        self.pipe.close();
    }

    /// What happened since the last call.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(event) = self.pipe.try_recv() {
            match event {
                PipeEvent::Open => {}
                // once both ends talk straight the platform's part is over; it may go
                PipeEvent::Closed(_) if self.is_direct() => {}
                PipeEvent::Closed(reason) => {
                    if !matches!(self.stage, Stage::Dead) {
                        self.stage = Stage::Dead;
                        events.push(Event::Closed(reason));
                    }
                }
                PipeEvent::Frame(frame) if frame == SWITCH => {
                    self.in_direct = true;
                    for held in std::mem::take(&mut self.held) {
                        self.take(&held, &mut events);
                    }
                    if self.is_direct() {
                        events.push(Event::Direct(true));
                    }
                }
                PipeEvent::Frame(frame) => self.take(&frame, &mut events),
            }
        }
        self.poll_direct(&mut events);
        self.retry_direct();
        events
    }

    /// A frame for the encryption; a bad one ends the channel.
    fn take(&mut self, frame: &[u8], events: &mut Vec<Event>) {
        if matches!(self.stage, Stage::Dead) {
            return;
        }
        if let Err(reason) = self.on_frame(frame, events) {
            self.close();
            events.push(Event::Closed(reason));
        }
    }

    fn poll_direct(&mut self, events: &mut Vec<Event>) {
        while let Some(event) = self.direct.as_ref().and_then(|d| d.try_recv()) {
            match event {
                direct::Event::Local(offer) => {
                    let control = if self.role == Role::Controller { Control::DirectOffer(offer) } else { Control::DirectAnswer(offer) };
                    if let Ok(text) = serde_json::to_string(&control) {
                        self.send(&text);
                    }
                }
                direct::Event::Up(peer) => {
                    self.direct_peer = Some(peer);
                    if !self.out_direct && self.is_ready() {
                        // everything before this goes through the platform, everything after it straight
                        self.pipe.send(SWITCH.to_vec());
                        self.out_direct = true;
                        if self.is_direct() {
                            events.push(Event::Direct(true));
                        }
                    }
                }
                direct::Event::Frame(frame) => {
                    if self.in_direct {
                        self.take(&frame, events);
                    } else if self.held.len() < MAX_HELD {
                        self.held.push(frame);
                    } else {
                        self.close();
                        events.push(Event::Closed("the direct connection is out of order".into()));
                    }
                }
                direct::Event::Down(_) if self.out_direct || self.in_direct => {
                    // frames may have been lost with it, and the encryption cannot go on after a gap
                    if !matches!(self.stage, Stage::Dead) {
                        self.close();
                        events.push(Event::Closed(crate::i18n::tr("The direct connection was lost").to_string()));
                    }
                }
                direct::Event::Down(_) | direct::Event::Failed(_) => {
                    if !self.out_direct && !self.in_direct {
                        self.direct = None;
                        self.failed_at = Some(std::time::Instant::now());
                    }
                }
            }
        }
    }

    /// A first try can fail for a passing reason (the other device was busy, a network permission was
    /// still being asked, the NAT was not open yet): the controlling end tries again after 10, 20, 40
    /// and 80 seconds, so the link does not stay on the platform until someone reconnects by hand.
    fn retry_direct(&mut self) {
        let Some(failed) = self.failed_at else { return };
        if self.direct.is_some() || self.out_direct || self.in_direct || !self.is_ready() || self.role != Role::Controller || self.retries >= 4 {
            return;
        }
        if failed.elapsed() >= std::time::Duration::from_secs(10 << self.retries) {
            self.retries += 1;
            self.failed_at = None;
            self.start_direct();
        }
    }

    /// The controlling end starts looking for a direct route as soon as the handshake is done.
    fn start_direct(&mut self) {
        let Some(upgrade) = &self.upgrade else { return };
        if self.direct.is_none() && self.role == Role::Controller {
            self.direct = Some(Direct::start(Role::Controller, None, (upgrade.options)(), upgrade.repaint.clone()));
        }
    }

    fn on_control(&mut self, control: Control) {
        let Some(upgrade) = self.upgrade.clone() else { return };
        match control {
            Control::DirectOffer(offer) if self.role == Role::Controlled && self.direct.is_none() => {
                self.direct = Some(Direct::start(Role::Controlled, Some(offer), (upgrade.options)(), upgrade.repaint.clone()));
            }
            Control::DirectAnswer(offer) if self.role == Role::Controller => {
                if let Some(direct) = &self.direct {
                    direct.set_peer(offer);
                }
            }
            _ => {}
        }
    }

    fn on_frame(&mut self, frame: &[u8], events: &mut Vec<Event>) -> Result<(), String> {
        match std::mem::replace(&mut self.stage, Stage::Dead) {
            Stage::Opening(opening) => {
                let session = opening.finish(frame).map_err(|e| e.to_string())?;
                events.push(Event::Ready(session.peer()));
                self.stage = Stage::Ready(session);
                self.start_direct();
            }
            Stage::Waiting { expected } => {
                let (session, answer) = secure::accept(&self.me, &self.bound.binding(), frame, &expected).map_err(|e| e.to_string())?;
                self.pipe.send(answer);
                events.push(Event::Ready(session.peer()));
                self.stage = Stage::Ready(session);
            }
            Stage::Ready(mut session) => {
                let message = session.open(frame).map_err(|e| e.to_string())?;
                self.stage = Stage::Ready(session);
                if let Some(bytes) = message {
                    let text = String::from_utf8(bytes).map_err(|_| "the other device sent text that is not UTF-8".to_string())?;
                    if text.starts_with("{\"t\":\"direct_") {
                        if let Ok(control) = serde_json::from_str::<Control>(&text) {
                            self.on_control(control);
                            return Ok(());
                        }
                    }
                    events.push(Event::Message(text));
                }
            }
            Stage::Dead => {}
        }
        Ok(())
    }
}

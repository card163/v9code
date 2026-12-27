//! A chat link never constructs a platform tunnel. Only candidates go through signaling.
use super::Packet;
use crate::remote::{
    direct::{Direct, Event, Offer, Options, Role},
    secure,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

enum Phase {
    Connecting,
    Waiting,
    Opening(Box<secure::Opening>),
    Ready(secure::Session),
}
pub(super) struct Link {
    pub call: String,
    pub user: u64,
    pub key: [u8; 32],
    pub initiator: bool,
    socket: Direct,
    phase: Phase,
    started: Instant,
}
pub(super) enum Change {
    Offer(Offer),
    Ready,
    Data(Packet),
    Closed,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.socket.close();
    }
}
impl Link {
    pub fn start(
        user: u64,
        key: [u8; 32],
        call: String,
        offer: Option<Offer>,
        options: Options,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let initiator = offer.is_none();
        let role = if initiator {
            Role::Controller
        } else {
            Role::Controlled
        };
        Self {
            user,
            key,
            call,
            initiator,
            socket: Direct::start(role, offer, options, repaint),
            phase: Phase::Connecting,
            started: Instant::now(),
        }
    }
    pub fn answer(&self, offer: Offer) {
        self.socket.set_peer(offer);
    }
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready(_))
    }
    pub fn send(&mut self, packet: &Packet) {
        if let Phase::Ready(session) = &mut self.phase {
            let bytes = serde_json::to_vec(packet).expect("serializable chat packet");
            match session.seal(&bytes) {
                Ok(frames) => {
                    for frame in frames {
                        self.socket.send(frame)
                    }
                }
                Err(_) => self.socket.close(),
            }
        }
    }
    pub fn poll(&mut self, me: &secure::Identity, local: &str, remote: &str) -> Option<Change> {
        if !self.ready() && self.started.elapsed() > Duration::from_secs(45) {
            return Some(Change::Closed);
        }
        let (controller, controlled) = if self.initiator {
            (local, remote)
        } else {
            (remote, local)
        };
        let label = format!("chat/{}", self.call);
        let binding = secure::Binding {
            tunnel: &label,
            controller,
            controlled,
        };
        while let Some(event) = self.socket.try_recv() {
            match event {
                Event::Local(offer) => return Some(Change::Offer(offer)),
                Event::Down(_) | Event::Failed(_) => return Some(Change::Closed),
                Event::Up(_) => {
                    if self.initiator {
                        let Ok((opening, first)) = secure::open(me, &self.key, &binding) else {
                            return Some(Change::Closed);
                        };
                        self.phase = Phase::Opening(Box::new(opening));
                        self.socket.send(first);
                    } else {
                        self.phase = Phase::Waiting;
                    }
                }
                Event::Frame(frame) => {
                    if let Phase::Ready(session) = &mut self.phase {
                        match session.open(&frame) {
                            Ok(Some(bytes)) => {
                                return Some(
                                    serde_json::from_slice(&bytes)
                                        .map(Change::Data)
                                        .unwrap_or(Change::Closed),
                                )
                            }
                            Ok(None) => continue,
                            Err(_) => return Some(Change::Closed),
                        }
                    }
                    let session = match std::mem::replace(&mut self.phase, Phase::Connecting) {
                        Phase::Opening(opening) => (*opening).finish(&frame),
                        Phase::Waiting => secure::accept(me, &binding, &frame, &self.key).map(
                            |(session, answer)| {
                                self.socket.send(answer);
                                session
                            },
                        ),
                        _ => return Some(Change::Closed),
                    };
                    let Ok(session) = session else {
                        return Some(Change::Closed);
                    };
                    self.phase = Phase::Ready(session);
                    return Some(Change::Ready);
                }
            }
        }
        None
    }
}

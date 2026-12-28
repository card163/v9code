//! Who is online and which relays are open. In memory, so one platform process owns it
//! (a second instance would need this state in Redis).

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use axum::extract::ws::Message;
use chrono::NaiveDateTime;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::util::now;

/// Frames queued per direction before a sender has to wait (backpressure).
pub const TUNNEL_QUEUE: usize = 32;
pub const MAX_TUNNELS_PER_USER: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    /// The controlling device that asked for the relay.
    A,
    /// The controlled device.
    B,
}

impl Side {
    pub fn peer(self) -> Side {
        match self {
            Side::A => Side::B,
            Side::B => Side::A,
        }
    }
    pub fn idx(self) -> usize {
        match self {
            Side::A => 0,
            Side::B => 1,
        }
    }
}

/// One side's two pipes: frames it sends go to `to_peer`, frames from the other side arrive on `from_peer`.
pub struct End {
    pub to_peer: mpsc::Sender<Message>,
    pub from_peer: mpsc::Receiver<Message>,
}

pub struct Tunnel {
    pub id: String,
    pub user_id: u64,
    pub a: String,
    pub b: String,
    pub purpose: String,
    pub created_at: NaiveDateTime,
    /// Hard stop of both sides (timeout, rejected, closed, device removed).
    pub cancel: CancellationToken,
    ends: Mutex<[Option<End>; 2]>,
    attached: [AtomicBool; 2],
    live: AtomicU32,
    /// Bytes relayed: `[0]` from A to B, `[1]` from B to A.
    pub bytes: [AtomicU64; 2],
    reason: Mutex<String>,
    finalized: AtomicBool,
    connected_marked: AtomicBool,
}

impl Tunnel {
    fn new(user_id: u64, a: &str, b: &str, purpose: &str) -> Arc<Tunnel> {
        let (tx_ab, rx_ab) = mpsc::channel(TUNNEL_QUEUE);
        let (tx_ba, rx_ba) = mpsc::channel(TUNNEL_QUEUE);
        Arc::new(Tunnel {
            id: uuid::Uuid::new_v4().to_string(),
            user_id,
            a: a.to_string(),
            b: b.to_string(),
            purpose: purpose.to_string(),
            created_at: now(),
            cancel: CancellationToken::new(),
            ends: Mutex::new([
                Some(End { to_peer: tx_ab, from_peer: rx_ba }),
                Some(End { to_peer: tx_ba, from_peer: rx_ab }),
            ]),
            attached: [AtomicBool::new(false), AtomicBool::new(false)],
            live: AtomicU32::new(0),
            bytes: [AtomicU64::new(0), AtomicU64::new(0)],
            reason: Mutex::new(String::new()),
            finalized: AtomicBool::new(false),
            connected_marked: AtomicBool::new(false),
        })
    }

    pub fn side_of(&self, device_id: &str) -> Option<Side> {
        if device_id == self.a {
            Some(Side::A)
        } else if device_id == self.b {
            Some(Side::B)
        } else {
            None
        }
    }

    /// Takes a side's pipes. Each side can attach once; None when it already did.
    pub fn attach(&self, side: Side) -> Option<End> {
        let end = self.ends.lock().unwrap()[side.idx()].take()?;
        self.attached[side.idx()].store(true, Ordering::SeqCst);
        self.live.fetch_add(1, Ordering::SeqCst);
        Some(end)
    }

    pub fn is_attached(&self, side: Side) -> bool {
        self.attached[side.idx()].load(Ordering::SeqCst)
    }

    pub fn both_attached(&self) -> bool {
        self.is_attached(Side::A) && self.is_attached(Side::B)
    }

    /// True once, for whoever sees both sides connected first.
    pub fn mark_connected(&self) -> bool {
        self.both_attached() && !self.connected_marked.swap(true, Ordering::SeqCst)
    }

    /// A side's socket is gone. True for the last one, which must call `Hub::finish`.
    pub fn side_done(&self) -> bool {
        self.live.fetch_sub(1, Ordering::SeqCst) == 1
    }

    pub fn live(&self) -> u32 {
        self.live.load(Ordering::SeqCst)
    }

    /// Stops both sides. The first reason given is the one kept.
    pub fn end(&self, reason: &str) {
        {
            let mut r = self.reason.lock().unwrap();
            if r.is_empty() {
                *r = reason.to_string();
            }
        }
        self.cancel.cancel();
    }

    pub fn reason(&self) -> String {
        self.reason.lock().unwrap().clone()
    }

    pub fn bytes_ab(&self) -> u64 {
        self.bytes[0].load(Ordering::Relaxed)
    }

    pub fn bytes_ba(&self) -> u64 {
        self.bytes[1].load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
struct DeviceConn {
    conn_id: u64,
    user_id: u64,
    tx: mpsc::Sender<String>,
    cancel: CancellationToken,
}

/// Per user, the platform-relayed connections that are open (by slot id), each with the token that ends it.
type PresetRelays = HashMap<u64, HashMap<u64, (u64, CancellationToken)>>;

#[derive(Default)]
pub struct Hub {
    devices: Mutex<HashMap<String, DeviceConn>>,
    tunnels: Mutex<HashMap<String, Arc<Tunnel>>>,
    next_conn: AtomicU64,
    /// Open connections to platform proxies, by user.
    /// user -> relay id -> (the platform connection it carries, how to cut it)
    preset_relays: Mutex<PresetRelays>,
}

impl Hub {
    // ------------------------------------------------------ presence

    /// Registers the device's control connection. A previous one of the same device is closed.
    pub fn register(&self, device_id: &str, user_id: u64) -> (u64, mpsc::Receiver<String>, CancellationToken) {
        let conn_id = self.next_conn.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = mpsc::channel(64);
        let cancel = CancellationToken::new();
        let old = self
            .devices
            .lock()
            .unwrap()
            .insert(device_id.to_string(), DeviceConn { conn_id, user_id, tx, cancel: cancel.clone() });
        if let Some(old) = old {
            old.cancel.cancel();
        }
        (conn_id, rx, cancel)
    }

    /// Removes the connection unless a newer one replaced it. True when the device went offline.
    pub fn unregister(&self, device_id: &str, conn_id: u64) -> bool {
        let mut devices = self.devices.lock().unwrap();
        match devices.get(device_id) {
            Some(c) if c.conn_id == conn_id => {
                devices.remove(device_id);
                true
            }
            _ => false,
        }
    }

    pub fn is_online(&self, device_id: &str) -> bool {
        self.devices.lock().unwrap().contains_key(device_id)
    }

    pub fn online_of(&self, user_id: u64) -> HashSet<String> {
        self.devices.lock().unwrap().iter().filter(|(_, c)| c.user_id == user_id).map(|(id, _)| id.clone()).collect()
    }

    /// Sends to a device of the same user. False when it is offline or too slow to keep up (then it is dropped).
    pub fn send_to(&self, device_id: &str, user_id: u64, msg: &serde_json::Value) -> bool {
        let conn = match self.devices.lock().unwrap().get(device_id) {
            Some(c) if c.user_id == user_id => c.clone(),
            _ => return false,
        };
        match conn.tx.try_send(msg.to_string()) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                conn.cancel.cancel();
                false
            }
            Err(_) => false,
        }
    }

    pub fn broadcast_user(&self, user_id: u64, except: Option<&str>, msg: &serde_json::Value) {
        let ids: Vec<String> = self
            .devices
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, c)| c.user_id == user_id && Some(id.as_str()) != except)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.send_to(&id, user_id, msg);
        }
    }

    /// Registers one more connection of the user to platform connection `preset`. None at the limit; otherwise its
    /// id and the token that is cancelled when it has to be cut.
    pub fn preset_relay_acquire(&self, user_id: u64, preset: u64, limit: usize) -> Option<(u64, CancellationToken)> {
        let mut m = self.preset_relays.lock().unwrap();
        let mine = m.entry(user_id).or_default();
        if mine.len() >= limit {
            return None;
        }
        let id = self.next_conn.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = CancellationToken::new();
        mine.insert(id, (preset, cancel.clone()));
        Some((id, cancel))
    }

    pub fn preset_relay_release(&self, user_id: u64, id: u64) {
        let mut m = self.preset_relays.lock().unwrap();
        if let Some(mine) = m.get_mut(&user_id) {
            mine.remove(&id);
            if mine.is_empty() {
                m.remove(&user_id);
            }
        }
    }

    /// Closes every connection the user has to a platform proxy.
    pub fn kick_preset_relays(&self, user_id: u64) {
        self.kick_user_presets(user_id, &[]);
    }

    /// Closes the user's connections to platform connections other than `keep`.
    pub fn kick_user_presets(&self, user_id: u64, keep: &[u64]) {
        if let Some(mine) = self.preset_relays.lock().unwrap().get(&user_id) {
            for (preset, cancel) in mine.values() {
                if !keep.contains(preset) {
                    cancel.cancel();
                }
            }
        }
    }

    /// Closes everybody's connections to one platform connection (it was switched off or removed).
    pub fn kick_preset_all(&self, preset: u64) {
        for mine in self.preset_relays.lock().unwrap().values() {
            for (p, cancel) in mine.values() {
                if *p == preset {
                    cancel.cancel();
                }
            }
        }
    }

    /// Sends to every device that is online, whoever it belongs to.
    pub fn broadcast_all(&self, msg: &serde_json::Value) {
        let all: Vec<(String, u64)> = self.devices.lock().unwrap().iter().map(|(id, c)| (id.clone(), c.user_id)).collect();
        for (id, user) in all {
            self.send_to(&id, user, msg);
        }
    }

    /// Cuts a device off: its control connection and every relay it is part of.
    pub fn kick_device(&self, device_id: &str, reason: &str) {
        if let Some(c) = self.devices.lock().unwrap().get(device_id) {
            c.cancel.cancel();
        }
        let hit: Vec<Arc<Tunnel>> = self.tunnels.lock().unwrap().values().filter(|t| t.a == device_id || t.b == device_id).cloned().collect();
        for t in hit {
            t.end(reason);
        }
    }

    /// Shutdown: everything closes.
    pub fn close_all(&self) {
        for c in self.devices.lock().unwrap().values() {
            c.cancel.cancel();
        }
        for t in self.tunnels.lock().unwrap().values() {
            t.end("server-shutdown");
        }
    }

    // ------------------------------------------------------- tunnels

    pub fn create_tunnel(&self, user_id: u64, a: &str, b: &str, purpose: &str) -> Result<Arc<Tunnel>, &'static str> {
        let mut tunnels = self.tunnels.lock().unwrap();
        if tunnels.values().filter(|t| t.user_id == user_id).count() >= MAX_TUNNELS_PER_USER {
            return Err("too many open relays");
        }
        let t = Tunnel::new(user_id, a, b, purpose);
        tunnels.insert(t.id.clone(), t.clone());
        Ok(t)
    }

    pub fn tunnel(&self, id: &str) -> Option<Arc<Tunnel>> {
        self.tunnels.lock().unwrap().get(id).cloned()
    }

    pub fn tunnels_of(&self, user_id: u64) -> Vec<Arc<Tunnel>> {
        self.tunnels.lock().unwrap().values().filter(|t| t.user_id == user_id).cloned().collect()
    }

    /// Removes the tunnel once; true for the caller that did, who then records it.
    pub fn finish(&self, t: &Tunnel) -> bool {
        if t.finalized.swap(true, Ordering::SeqCst) {
            return false;
        }
        t.cancel.cancel();
        self.tunnels.lock().unwrap().remove(&t.id);
        true
    }
}

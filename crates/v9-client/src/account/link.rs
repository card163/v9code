//! Keeps this computer online on the platform: a WebSocket to `/ws/device` for as long as the
//! account is signed in, opened again when it drops. Through it the platform tells the computer
//! which of the user's devices are online (and, later, that another one wants to control it).

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error as WsError, Message};

use super::{Msg, Net};

const FIRST_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// A connection that held this long starts the next retry from the short wait again.
const STABLE_AFTER: Duration = Duration::from_secs(30);
/// The platform pings every 25 seconds; a connection silent for this long is dead.
const SILENT_LIMIT: Duration = Duration::from_secs(90);

/// One of the user's devices, as the platform lists it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub app_version: String,
    /// `client` (an app, can be controlled) or `web` (a browser page).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub allow_remote: bool,
    #[serde(default)]
    pub online: bool,
    /// Its encryption key (base64url); the controlling end needs it to set up a session.
    #[serde(default)]
    pub public_key: Option<String>,
}

/// A request from another device of the user's to control this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub tunnel: String,
    pub from: String,
    pub from_name: String,
    /// The key the platform lists for the caller (base64url).
    pub from_public_key: String,
}

/// What the connection reports to the account.
pub(super) enum Event {
    Connected,
    Disconnected,
    /// The full list (the platform's first message, or a refetch).
    Devices(Vec<Device>),
    Presence { id: String, online: bool },
    /// A device was renamed, unbound or changed its settings: fetch the list again.
    Changed,
    /// Another device wants to control this one.
    Incoming(Incoming),
}

enum Ended {
    /// The platform does not accept the token any more.
    Unauthorized,
    Dropped,
}

/// Starts the connection on its own thread. The returned handle stops it: `notify_one`.
pub(super) fn spawn(net: Net, token: String) -> Arc<Notify> {
    let stop = Arc::new(Notify::new());
    let signal = stop.clone();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(run(net, token, signal));
    });
    stop
}

async fn run(net: Net, token: String, stop: Arc<Notify>) {
    let mut wait = FIRST_RETRY;
    loop {
        let started = Instant::now();
        let ended = tokio::select! {
            _ = stop.notified() => return,
            ended = session(&net, &token) => ended,
        };
        net.send(Msg::Link { token: token.clone(), event: Event::Disconnected });
        if matches!(ended, Ended::Unauthorized) {
            net.send(Msg::Expired { token });
            return;
        }
        if started.elapsed() >= STABLE_AFTER {
            wait = FIRST_RETRY;
        }
        tokio::select! {
            _ = stop.notified() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(MAX_RETRY);
    }
}

/// `https://host` is `wss://host/ws/device`; `http://` (a local platform) is `ws://`.
fn socket_url(base: &str) -> String {
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}/ws/device")
}

/// One connection, from the handshake until it ends.
async fn session(net: &Net, token: &str) -> Ended {
    let Ok(mut request) = socket_url(&net.base).into_client_request() else { return Ended::Dropped };
    let Ok(auth) = format!("Bearer {token}").parse() else { return Ended::Dropped };
    request.headers_mut().insert("Authorization", auth);
    let mut socket = match tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(request)).await {
        Ok(Ok((socket, _))) => socket,
        Ok(Err(WsError::Http(response))) if response.status() == 401 => return Ended::Unauthorized,
        _ => return Ended::Dropped,
    };
    let send = |event| net.send(Msg::Link { token: token.to_string(), event });
    send(Event::Connected);
    loop {
        match tokio::time::timeout(SILENT_LIMIT, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Some(event) = parse(&text) {
                    send(event);
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => return Ended::Dropped,
            Ok(Some(Ok(_))) => {} // pings are answered by the socket itself
        }
    }
}

fn parse(text: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(text).ok()?;
    match v["type"].as_str()? {
        "hello" => Some(Event::Devices(serde_json::from_value(v["devices"].clone()).ok()?)),
        "presence" => Some(Event::Presence { id: v["device_id"].as_str()?.to_string(), online: v["online"].as_bool()? }),
        "devices.changed" => Some(Event::Changed),
        "tunnel.incoming" => Some(Event::Incoming(Incoming {
            tunnel: v["tunnel"].as_str()?.to_string(),
            from: v["from"].as_str()?.to_string(),
            from_name: v["from_name"].as_str().unwrap_or("").to_string(),
            from_public_key: v["from_public_key"].as_str()?.to_string(),
        })),
        _ => None, // `signal` has no use here yet
    }
}

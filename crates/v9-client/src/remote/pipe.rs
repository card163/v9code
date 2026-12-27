//! One end of a tunnel through the platform: a WebSocket to `/ws/tunnel/{id}` that carries opaque binary
//! frames. The platform copies them to the other end and cannot read them (see `secure`).

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc as tokio_mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error as WsError, Message};

use crate::i18n::tr;

/// The platform pings every 25 seconds; silence for this long means the tunnel is dead.
const SILENT_LIMIT: Duration = Duration::from_secs(90);
const CONNECT_LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq, Eq)]
pub enum PipeEvent {
    /// The platform accepted this end.
    Open,
    Frame(Vec<u8>),
    /// The tunnel is over, with a reason a person can read.
    Closed(String),
}

pub struct Pipe {
    tx: Option<tokio_mpsc::UnboundedSender<Vec<u8>>>,
    rx: mpsc::Receiver<PipeEvent>,
}

impl Pipe {
    /// Queues a frame; it goes out as soon as the tunnel is open.
    pub fn send(&self, frame: Vec<u8>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(frame);
        }
    }

    pub fn try_recv(&self) -> Option<PipeEvent> {
        self.rx.try_recv().ok()
    }

    /// Ends this side; the other end is told by the platform.
    pub fn close(&mut self) {
        self.tx = None;
    }
}

/// `https://host` is `wss://host/ws/tunnel/{id}`; `http://` (a local platform) is `ws://`.
fn socket_url(base: &str, tunnel: &str) -> String {
    let origin = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{origin}/ws/tunnel/{tunnel}")
}

/// Opens this device's end of `tunnel` on its own thread. Dropping the `Pipe` (or `close`) closes it.
pub fn open(base: &str, token: &str, tunnel: &str, repaint: Arc<dyn Fn() + Send + Sync>) -> Pipe {
    let (out_tx, out_rx) = tokio_mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel();
    let (url, token) = (socket_url(base, tunnel), token.to_string());
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        let emit = |event| {
            let _ = event_tx.send(event);
            repaint();
        };
        let reason = runtime.block_on(pump(&url, &token, out_rx, &emit));
        emit(PipeEvent::Closed(reason));
    });
    Pipe { tx: Some(out_tx), rx: event_rx }
}

async fn pump(url: &str, token: &str, mut out: tokio_mpsc::UnboundedReceiver<Vec<u8>>, emit: &dyn Fn(PipeEvent)) -> String {
    let Ok(mut request) = url.into_client_request() else { return tr("Cannot reach the platform").to_string() };
    let Ok(auth) = format!("Bearer {token}").parse() else { return tr("Cannot reach the platform").to_string() };
    request.headers_mut().insert("Authorization", auth);
    let mut socket = match tokio::time::timeout(CONNECT_LIMIT, tokio_tungstenite::connect_async(request)).await {
        Ok(Ok((socket, _))) => socket,
        Ok(Err(WsError::Http(response))) if response.status() == 404 => return tr("The connection request expired").to_string(),
        Ok(Err(WsError::Http(response))) if response.status() == 401 || response.status() == 403 => return tr("The platform refused the connection").to_string(),
        _ => return tr("Cannot reach the platform").to_string(),
    };
    emit(PipeEvent::Open);
    loop {
        tokio::select! {
            frame = out.recv() => match frame {
                Some(frame) => {
                    if socket.send(Message::binary(frame)).await.is_err() {
                        return tr("The connection was lost").to_string();
                    }
                }
                // this side let go: say goodbye
                None => {
                    let _ = socket.close(None).await;
                    return tr("Disconnected").to_string();
                }
            },
            incoming = tokio::time::timeout(SILENT_LIMIT, socket.next()) => match incoming {
                Ok(Some(Ok(Message::Binary(bytes)))) => emit(PipeEvent::Frame(bytes.to_vec())),
                Ok(Some(Ok(Message::Close(frame)))) => return close_reason(frame.map(|f| f.reason.to_string())),
                Ok(Some(Ok(_))) => {} // pings are answered by the socket; text is not part of the protocol
                Ok(Some(Err(_))) | Ok(None) | Err(_) => return tr("The connection was lost").to_string(),
            },
        }
    }
}

/// The platform says why it closes a tunnel (`rejected`, `closed`, `timeout` …).
fn close_reason(reason: Option<String>) -> String {
    match reason.as_deref() {
        Some("idle-timeout") => tr("The connection was lost").to_string(),
        Some("rejected") => tr("The other device declined").to_string(),
        Some("timeout") => tr("The other device did not answer in time").to_string(),
        Some("peer closed") | Some("closed") | Some("") | None => tr("The other device disconnected").to_string(),
        Some("device-unbound") | Some("signed-out") => tr("The other device signed out").to_string(),
        Some("remote-control-disabled") => tr("Remote control was turned off on the other device").to_string(),
        Some(other) => other.to_string(),
    }
}

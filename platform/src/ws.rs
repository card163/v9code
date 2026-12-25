//! The two WebSocket endpoints.
//!
//! `/ws/device`  – a device's control connection: shows it online, tells it about other devices
//!                 and incoming relay requests, and carries small signalling messages between devices.
//! `/ws/tunnel/{id}` – one side of a relay. The platform copies every frame from one side to the other.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    auth::WsAuth,
    db,
    error::{ApiError, ApiResult},
    hub::{End, Side, Tunnel},
    routes::tunnels::finish,
    state::AppState,
    util::now,
};

/// Largest relayed frame. ACP messages carry file contents, so this is generous.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// What one side may send before the other side has connected.
const EARLY_LIMIT: usize = 1024 * 1024;
const PING_EVERY: Duration = Duration::from_secs(25);
const IDLE_LIMIT: Duration = Duration::from_secs(75);
const MAX_CONTROL_MSG: usize = 64 * 1024;

fn close_frame(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame { code, reason: reason.chars().take(100).collect::<String>().into() }))
}

// ------------------------------------------------------------ control

pub async fn device(State(st): State<AppState>, WsAuth(ctx): WsAuth, ws: WebSocketUpgrade) -> ApiResult<Response> {
    let device_id = ctx.device_id.clone().ok_or_else(|| ApiError::bad("this token is not bound to a device"))?;
    let dev = db::device_by_id(&st.db, ctx.user_id, &device_id).await?.ok_or_else(ApiError::unauthorized)?;
    Ok(ws.max_message_size(MAX_CONTROL_MSG).max_frame_size(MAX_CONTROL_MSG).on_upgrade(move |sock| device_socket(st, ctx.user_id, dev, sock)))
}

async fn device_socket(st: AppState, user_id: u64, dev: db::DeviceRow, sock: WebSocket) {
    let device_id = dev.id.clone();
    let (conn_id, mut rx, cancel) = st.hub.register(&device_id, user_id);
    let (mut sink, mut stream) = sock.split();

    // the first message: who is who
    let online = st.hub.online_of(user_id);
    let devices: Vec<_> = db::devices_of(&st.db, user_id).await.unwrap_or_default().iter().map(|d| d.out(online.contains(&d.id))).collect();
    st.hub.send_to(&device_id, user_id, &json!({ "type": "hello", "device_id": device_id, "devices": devices }));
    st.hub.broadcast_user(user_id, Some(&device_id), &json!({ "type": "presence", "device_id": device_id, "online": true }));
    db::touch_device(&st.db, &device_id).await;

    let writer_cancel = cancel.clone();
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            tokio::select! {
                _ = writer_cancel.cancelled() => {
                    let _ = sink.send(close_frame(1000, "closed")).await;
                    break;
                }
                m = rx.recv() => match m {
                    Some(s) => if sink.send(Message::Text(s.into())).await.is_err() { break },
                    None => break,
                },
                _ = ping.tick() => if sink.send(Message::Ping(Default::default())).await.is_err() { break },
            }
        }
        writer_cancel.cancel();
    });

    loop {
        let next = tokio::select! {
            _ = cancel.cancelled() => break,
            n = tokio::time::timeout(IDLE_LIMIT, stream.next()) => n,
        };
        let msg = match next {
            Ok(Some(Ok(m))) => m,
            _ => break, // closed, error, or silent for too long
        };
        match msg {
            Message::Text(t) => control_message(&st, user_id, &device_id, &t),
            Message::Close(_) => break,
            _ => {}
        }
    }

    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    if st.hub.unregister(&device_id, conn_id) {
        st.hub.broadcast_user(user_id, Some(&device_id), &json!({ "type": "presence", "device_id": device_id, "online": false }));
        db::touch_device(&st.db, &device_id).await;
    }
}

fn control_message(st: &AppState, user_id: u64, device_id: &str, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        st.hub.send_to(device_id, user_id, &json!({ "type": "error", "code": "bad_json" }));
        return;
    };
    match v.get("type").and_then(Value::as_str) {
        Some("ping") => {
            st.hub.send_to(device_id, user_id, &json!({ "type": "pong" }));
        }
        // `{"type":"signal","to":"<device>","data":{…}}`: opaque message to another device of the account
        // (offers, candidates, "please connect to me" …). The platform adds who it came from.
        Some("signal") => {
            let Some(to) = v.get("to").and_then(Value::as_str) else {
                st.hub.send_to(device_id, user_id, &json!({ "type": "error", "code": "missing_to" }));
                return;
            };
            let msg = json!({ "type": "signal", "from": device_id, "data": v.get("data").cloned().unwrap_or(Value::Null) });
            if !st.hub.send_to(to, user_id, &msg) {
                st.hub.send_to(device_id, user_id, &json!({ "type": "error", "code": "device_offline", "to": to }));
            }
        }
        _ => {
            st.hub.send_to(device_id, user_id, &json!({ "type": "error", "code": "unknown_type" }));
        }
    }
}

// -------------------------------------------------------------- relay

pub async fn tunnel(State(st): State<AppState>, WsAuth(ctx): WsAuth, Path(id): Path<String>, ws: WebSocketUpgrade) -> ApiResult<Response> {
    let device_id = ctx.device_id.clone().ok_or_else(|| ApiError::bad("this token is not bound to a device"))?;
    let t = st.hub.tunnel(&id).filter(|t| t.user_id == ctx.user_id).ok_or_else(|| ApiError::not_found("no such relay (expired, closed or never created)"))?;
    let side = t.side_of(&device_id).ok_or_else(|| ApiError::forbidden("this device is not part of the relay"))?;
    Ok(ws.max_message_size(MAX_FRAME).max_frame_size(MAX_FRAME).on_upgrade(move |sock| tunnel_socket(st, t, side, sock)))
}

fn since(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

async fn tunnel_socket(st: AppState, t: Arc<Tunnel>, side: Side, sock: WebSocket) {
    let (mut sink, mut stream) = sock.split();
    let Some(End { to_peer, mut from_peer }) = t.attach(side) else {
        let _ = sink.send(close_frame(4409, "this side is already connected")).await;
        return;
    };
    if t.mark_connected() {
        let _ = sqlx_set_connected(&st, &t).await;
    }

    let t0 = Instant::now();
    let last_seen = Arc::new(AtomicU64::new(0));
    let stop = CancellationToken::new();

    // peer -> this socket, and the keepalive
    let writer = {
        let (t, stop, last_seen) = (t.clone(), stop.clone(), last_seen.clone());
        tokio::spawn(async move {
            let mut ping = tokio::time::interval(PING_EVERY);
            ping.tick().await;
            loop {
                tokio::select! {
                    _ = t.cancel.cancelled() => {
                        let reason = t.reason();
                        let _ = sink.send(close_frame(1000, if reason.is_empty() { "closed" } else { &reason })).await;
                        break;
                    }
                    _ = stop.cancelled() => break,
                    m = from_peer.recv() => match m {
                        Some(m) => if sink.send(m).await.is_err() { break },
                        // the peer is gone and everything it sent has been delivered
                        None => {
                            let _ = sink.send(close_frame(1000, "peer closed")).await;
                            break;
                        }
                    },
                    _ = ping.tick() => {
                        if since(t0).saturating_sub(last_seen.load(Ordering::Relaxed)) > IDLE_LIMIT.as_millis() as u64 {
                            t.end("idle-timeout");
                            continue;
                        }
                        if sink.send(Message::Ping(Default::default())).await.is_err() { break }
                    }
                }
            }
            let _ = sink.close().await;
            stop.cancel();
        })
    };

    // this socket -> peer
    let peer = side.peer();
    let mut early = 0usize;
    loop {
        let next = tokio::select! {
            _ = t.cancel.cancelled() => break,
            _ = stop.cancelled() => break,
            n = stream.next() => n,
        };
        let msg = match next {
            Some(Ok(m)) => m,
            _ => break,
        };
        last_seen.store(since(t0), Ordering::Relaxed);
        let len = match &msg {
            Message::Text(s) => s.len(),
            Message::Binary(b) => b.len(),
            Message::Close(_) => break,
            _ => continue, // pings are answered by the socket itself, pongs only count as activity
        };
        if !t.is_attached(peer) {
            early += len;
            if early > EARLY_LIMIT {
                t.end("peer-not-connected");
                break;
            }
        }
        t.bytes[side.idx()].fetch_add(len as u64, Ordering::Relaxed);
        // waits when the peer is slow; that is the backpressure
        let sent = tokio::select! {
            _ = t.cancel.cancelled() => break,
            _ = stop.cancelled() => break,
            r = to_peer.send(msg) => r,
        };
        if sent.is_err() {
            break; // the peer's socket is gone
        }
    }

    // Closing our sender tells the peer's writer there is nothing more; it delivers what is queued, then closes.
    drop(to_peer);
    stop.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    if t.side_done() {
        finish(&st, &t).await;
    }
}

async fn sqlx_set_connected(st: &AppState, t: &Tunnel) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE tunnels SET connected_at = ? WHERE id = ?").bind(now()).bind(&t.id).execute(&st.db).await?;
    Ok(())
}

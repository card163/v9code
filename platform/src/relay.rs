//! `/ws/preset/{id}`: the connection to a proxy the platform provides, made by the platform.
//!
//! The client opens a WebSocket here with its own platform token. The platform opens the real one to the
//! proxy, with the proxy's token, and copies every frame both ways. The address and the token of the proxy
//! never reach the client.

use std::time::Duration;

use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::StatusCode,
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use sqlx::FromRow;
use tokio_tungstenite::tungstenite::{self, Message as Up};

use crate::{
    auth::WsAuth,
    error::{ApiError, ApiResult},
    state::AppState,
    ws::MAX_FRAME,
};

/// Connections to platform proxies one user may have open at once.
const MAX_PER_USER: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(25);
/// The client pings every 20 seconds; silence for this long means it is gone.
const IDLE_LIMIT: Duration = Duration::from_secs(90);

/// What the client may pass on to the proxy (the token is not one of them).
#[derive(Deserialize)]
pub struct RelayQuery {
    agent: Option<String>,
    depth: Option<u32>,
    stats: Option<String>,
}

#[derive(FromRow)]
struct Target {
    address: String,
    token: String,
    agent: String,
}

/// `host:port` or a `ws://` / `wss://` address as a base URL without a trailing slash.
pub fn upstream_base(address: &str) -> Result<String, String> {
    let a = address.trim().trim_end_matches('/');
    if a.is_empty() || a.contains(char::is_whitespace) {
        return Err("the address must be host:port or a ws:// URL".into());
    }
    let base = if a.starts_with("ws://") || a.starts_with("wss://") {
        a.to_string()
    } else if a.contains("://") {
        return Err("the address must be host:port or a ws:// URL".into());
    } else {
        format!("ws://{a}")
    };
    url::Url::parse(&base).ok().filter(|u| u.host_str().is_some()).ok_or("the address is not valid")?;
    Ok(base)
}

fn upstream_url(t: &Target, q: &RelayQuery) -> Result<String, String> {
    let mut url = url::Url::parse(&format!("{}/", upstream_base(&t.address)?)).map_err(|e| e.to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("token", &t.token);
        // the agent the administrator fixed wins over what the client asks for
        let agent = if t.agent.is_empty() { q.agent.as_deref().unwrap_or("") } else { t.agent.as_str() };
        if !agent.is_empty() {
            pairs.append_pair("agent", agent);
        }
        if let Some(d) = q.depth.filter(|d| *d > 0) {
            pairs.append_pair("depth", &d.to_string());
        }
        if q.stats.as_deref() == Some("1") {
            pairs.append_pair("stats", "1");
        }
    }
    Ok(url.into())
}

/// Counts the connection for its user until it ends.
struct Slot {
    st: AppState,
    user: u64,
    id: u64,
    /// Cancelled when the user is disabled.
    cut: tokio_util::sync::CancellationToken,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.st.hub.preset_relay_release(self.user, self.id);
    }
}

pub async fn preset(State(st): State<AppState>, WsAuth(ctx): WsAuth, Path(id): Path<u64>, Query(q): Query<RelayQuery>, ws: WebSocketUpgrade) -> ApiResult<Response> {
    let target: Target = sqlx::query_as(
        "SELECT p.address, p.token, p.agent FROM preset_connections p JOIN user_presets up ON up.preset_id = p.id AND up.user_id = ? WHERE p.id = ? AND p.enabled = 1",
    )
        .bind(ctx.user_id)
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError::not_found("no such connection"))?;
    let Some((slot_id, cut)) = st.hub.preset_relay_acquire(ctx.user_id, id, MAX_PER_USER) else {
        return Err(ApiError::too_many());
    };
    let slot = Slot { st: st.clone(), user: ctx.user_id, id: slot_id, cut };
    let url = upstream_url(&target, &q).map_err(|e| {
        tracing::error!("preset {id}: {e}");
        ApiError::new(StatusCode::BAD_GATEWAY, "preset_unavailable", "the connection is not set up correctly")
    })?;
    // connect first, so a refusal reaches the client as an HTTP status, as it would from the proxy itself
    let upstream = match tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async_with_config(url.as_str(), Some(ws_config()), false)).await {
        Ok(Ok((up, _))) => up,
        Ok(Err(tungstenite::Error::Http(r))) => {
            let status = r.status().as_u16();
            tracing::warn!("preset {id}: the proxy answered HTTP {status}");
            return Err(match status {
                404 => ApiError::not_found("the proxy does not know that agent"),
                503 => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "busy", "the proxy has no free session slot"),
                // 401 here is the platform's own token for the proxy being wrong: not the user's doing
                _ => ApiError::new(StatusCode::BAD_GATEWAY, "preset_unavailable", "the connection is not available"),
            });
        }
        Ok(Err(e)) => {
            tracing::warn!("preset {id}: cannot reach the proxy: {}", e.to_string().replace(&target.token, "***"));
            return Err(ApiError::new(StatusCode::BAD_GATEWAY, "preset_unavailable", "the connection is not available"));
        }
        Err(_) => return Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, "preset_timeout", "the proxy did not answer in time")),
    };
    Ok(ws.max_message_size(MAX_FRAME).max_frame_size(MAX_FRAME).on_upgrade(move |client| pipe(client, upstream, slot)))
}

fn ws_config() -> tungstenite::protocol::WebSocketConfig {
    tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MAX_FRAME)).max_frame_size(Some(MAX_FRAME))
}

type Upstream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn close(reason: &str) -> Message {
    Message::Close(Some(CloseFrame { code: 1000, reason: reason.into() }))
}

/// Copies frames both ways until either side ends; each direction waits for the other side to take a frame
/// (backpressure), and neither blocks the other.
async fn pipe(client: WebSocket, upstream: Upstream, slot: Slot) {
    let (mut to_client, mut from_client) = client.split();
    let (mut to_proxy, mut from_proxy) = upstream.split();

    let up = async {
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            tokio::select! {
                m = tokio::time::timeout(IDLE_LIMIT, from_client.next()) => {
                    let out = match m {
                        Ok(Some(Ok(Message::Text(t)))) => Up::text(t.as_str()),
                        Ok(Some(Ok(Message::Binary(b)))) => Up::Binary(b.to_vec().into()),
                        Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                        _ => break, // closed, failed, or silent for too long
                    };
                    if to_proxy.send(out).await.is_err() {
                        break;
                    }
                }
                // the proxy may drop a connection that says nothing for a while
                _ = ping.tick() => if to_proxy.send(Up::Ping(Default::default())).await.is_err() { break },
            }
        }
        let _ = to_proxy.close().await;
    };
    let down = async {
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            tokio::select! {
                m = from_proxy.next() => {
                    let out = match m {
                        Some(Ok(Up::Text(t))) => Message::Text(t.as_str().into()),
                        Some(Ok(Up::Binary(b))) => Message::Binary(b.to_vec().into()),
                        Some(Ok(Up::Ping(_) | Up::Pong(_) | Up::Frame(_))) => continue,
                        _ => break,
                    };
                    if to_client.send(out).await.is_err() {
                        break;
                    }
                }
                _ = ping.tick() => if to_client.send(Message::Ping(Default::default())).await.is_err() { break },
            }
        }
        let _ = to_client.send(close("proxy closed")).await;
    };
    // when one direction ends the other is dropped with it, and both sockets close
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = slot.cut.cancelled() => {}
    }
}

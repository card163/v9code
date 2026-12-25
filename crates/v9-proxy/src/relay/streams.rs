//! A replacement socket must authenticate normally and present the random key
//! issued by this listener for the same agent and proxy depth.
use super::*;
use std::collections::HashMap;
use tokio::sync::mpsc;
use v9_core::recovery::{Replay, GRACE, HEADER};

type Socket = tokio_tungstenite::WebSocketStream<TcpStream>;
type Key = (String, u32, String);
pub(super) type Registry = Arc<Mutex<HashMap<Key, mpsc::Sender<Socket>>>>;

pub(super) enum Route {
    Attach(mpsc::Sender<Socket>),
    New(Option<Registration>, tokio::sync::OwnedSemaphorePermit),
}

pub(super) struct Registration {
    registry: Registry,
    key: Key,
    replacements: mpsc::Receiver<Socket>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.registry.lock().unwrap().remove(&self.key);
    }
}

pub(super) fn route(
    req: &Request,
    resp: &mut Response,
    a: &Admitted,
    registry: Registry,
    slots: Arc<Semaphore>,
) -> Result<Route, ErrorResponse> {
    let offer = req.headers().get(HEADER);
    if let Some(key) = offer.filter(|value| *value != "new") {
        let token = key.to_str().map_err(|_| refuse(400, "invalid stream"))?;
        let lookup = (a.agent.name.clone(), a.depth, token.to_owned());
        let tx = registry
            .lock()
            .unwrap()
            .get(&lookup)
            .cloned()
            .ok_or_else(|| refuse(410, "stream expired"))?;
        resp.headers_mut().insert(HEADER, key.clone());
        return Ok(Route::Attach(tx));
    }
    let permit = slots.try_acquire_owned().map_err(|_| refuse(503, "too many sessions"))?;
    let registration = if offer.is_some() {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| refuse(500, "stream unavailable"))?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        resp.headers_mut().insert(HEADER, token.parse().unwrap());
        let key = (a.agent.name.clone(), a.depth, token);
        let (tx, replacements) = mpsc::channel(1);
        registry.lock().unwrap().insert(key.clone(), tx);
        Some(Registration {
            registry,
            key,
            replacements,
        })
    } else {
        None
    };
    Ok(Route::New(registration, permit))
}

/// 运行这条逻辑连接的 WebSocket，直到它结束，返回结束的原因（写进日志）。
/// 中途掉线但在宽限期内重新接上的不算结束，只记一行。
pub(super) async fn serve_socket(mut ws: Socket, mut wire: Lines, registration: Option<Registration>, label: &str) -> &'static str {
    let mut state = Replay::default();
    let Some(mut reg) = registration else {
        state.drive(ws, &mut wire, false).await;
        return "the socket closed (this client cannot resume a dropped connection)";
    };
    loop {
        // A new authenticated socket can arrive before the stale one times out.
        tokio::select! {
            Some(next) = reg.replacements.recv() => { ws=next; continue; }
            broken = state.drive(ws,&mut wire,true) => if !broken {
                return "the client closed the connection, or the stream broke (bad sequence, replay limit)";
            },
        }
        crate::log!("{label}: socket dropped, waiting up to {}s for the client to come back", GRACE.as_secs());
        let lost = std::time::Instant::now();
        let expiry = tokio::time::sleep(GRACE);
        tokio::pin!(expiry);
        loop {
            tokio::select! {
                _ = &mut expiry => return "the client did not come back within the grace period",
                Some(next) = reg.replacements.recv() => {
                    crate::log!("{label}: client is back after {:.1}s", lost.elapsed().as_secs_f32());
                    ws=next;
                    break;
                }
                line = wire.rx.recv() => {
                    let Some(line) = line else { return "the relay ended while the client was away" };
                    if !state.queue(line) { return "too much unsent data piled up while the client was away"; }
                }
            }
        }
    }
}

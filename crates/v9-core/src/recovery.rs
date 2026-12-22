//! A logical ACP connection can span multiple WebSockets. Each direction numbers
//! its lines independently. Only the socket changes: RPC waiters stay alive.
use crate::{link::ProxyLink, transport::Lines};
use futures_util::{SinkExt, StreamExt};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{timeout, Instant},
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message, Utf8Bytes},
    WebSocketStream,
};

pub const HEADER: &str = "x-v9-stream";
pub const GRACE: Duration = Duration::from_secs(120);
const LIMIT: usize = 64 * 1024 * 1024;

pub fn pair() -> (Lines, Lines) {
    let (a, b) = crate::line_queue::channel();
    let (c, d) = crate::line_queue::channel();
    (Lines { tx: a, rx: d }, Lines { tx: c, rx: b })
}

#[derive(Default)]
pub struct Replay {
    received: u64,
    sent: u64,
    bytes: usize,
    pending: VecDeque<(u64, Utf8Bytes)>,
}

impl Replay {
    pub fn queue(&mut self, line: String) -> bool {
        if self.bytes + line.len() > LIMIT || self.pending.len() >= 65536 {
            return false;
        }
        self.sent += 1;
        let frame = format!("{}\n{}", self.sent, line);
        self.bytes += frame.len();
        self.pending.push_back((self.sent, frame.into()));
        true
    }

    // "0\nN" acknowledges all lines through N. Duplicates are acknowledged
    // again, never forwarded (in particular, never run a prompt twice).
    async fn accept(&mut self, frame: &str, tx: &crate::line_queue::LineSender) -> Result<Option<String>, ()> {
        let (seq, body) = frame.split_once('\n').ok_or(())?;
        let seq = seq.parse::<u64>().map_err(|_| ())?;
        if seq == 0 {
            let through = body.parse::<u64>().map_err(|_| ())?;
            if through > self.sent {
                return Err(());
            }
            while self.pending.front().is_some_and(|(n, _)| *n <= through) {
                self.bytes -= self.pending.pop_front().unwrap().1.len();
            }
            return Ok(None);
        }
        if seq > self.received + 1 {
            return Err(());
        }
        if seq > self.received {
            tx.forward(body.to_owned()).await?;
            self.received = seq;
        }
        Ok(Some(format!("0\n{}", self.received)))
    }

    /// true means a transport failure that can be recovered. A local shutdown,
    /// invalid stream or exceeded replay limit ends the logical connection.
    pub async fn drive<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        mut ws: WebSocketStream<S>,
        lines: &mut Lines,
        reliable: bool,
    ) -> bool {
        let mut ping = tokio::time::interval(Duration::from_secs(15));
        ping.tick().await;
        let mut heard = Instant::now();
        let mut replay = self.pending.front().map_or(self.sent + 1, |(n, _)| *n);
        loop {
            let outgoing = tokio::select! {
                _ = lines.tx.closed() => { let _ = ws.close(None).await; return false; }
                msg = ws.next() => {
                    heard = Instant::now();
                    match msg {
                        Some(Ok(Message::Text(t))) if reliable => match self.accept(&t, &lines.tx).await {
                            Ok(Some(ack)) => Message::text(ack),
                            Ok(None) => continue,
                            Err(()) => return false,
                        },
                        Some(Ok(Message::Text(t))) => {
                            if lines.tx.forward(t.to_string()).await.is_err() { return false; }
                            continue;
                        }
                        Some(Ok(Message::Close(frame))) => {
                            use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
                            return frame.is_some_and(|f| !matches!(f.code, CloseCode::Normal | CloseCode::Policy));
                        }
                        Some(Ok(Message::Ping(data))) => Message::Pong(data),
                        Some(Ok(_)) => continue,
                        _ => return true,
                    }
                }
                _ = ping.tick() => {
                    if heard.elapsed() >= Duration::from_secs(45) { return true; }
                    Message::Ping(Default::default())
                }
                _ = std::future::ready(()), if replay <= self.sent => {
                    let Some((first,_)) = self.pending.front() else { replay = self.sent+1; continue };
                    replay = replay.max(*first);
                    let msg = Message::text(self.pending[(replay - first) as usize].1.clone());
                    replay += 1;
                    msg
                }
                line = lines.rx.recv(), if replay > self.sent => {
                    let Some(line) = line else { let _ = ws.close(None).await; return false };
                    if reliable {
                        if !self.queue(line) { return false; }
                        continue;
                    }
                    Message::text(line)
                }
            };
            if !matches!(timeout(Duration::from_secs(12), ws.send(outgoing)).await, Ok(Ok(()))) {
                return true;
            }
        }
    }
}

/// Old proxies ignore the offer and continue exchanging plain ACP lines.
pub async fn connect(link: &ProxyLink) -> Result<Lines, String> {
    connect_with_status(link, |_| {}).await
}

pub async fn connect_with_status(link: &ProxyLink, recovering: impl Fn(bool) + Send + 'static) -> Result<Lines, String> {
    let url = link.url()?;
    let request = |key: &str| {
        let mut req = url.as_str().into_client_request().map_err(|e| e.to_string())?;
        req.headers_mut()
            .insert(HEADER, key.parse().map_err(|_| "invalid stream key")?);
        Ok::<_, String>(req)
    };
    let (mut ws, response) = tokio_tungstenite::connect_async(request("new")?)
        .await
        .map_err(crate::transport::connect_error)?;
    let key = response
        .headers()
        .get(HEADER)
        .and_then(|s| s.to_str().ok())
        .map(str::to_owned);
    let resume = key.as_deref().map(request).transpose()?;
    let (app, mut wire) = pair();
    tokio::spawn(async move {
        let mut state = Replay::default();
        while state.drive(ws, &mut wire, resume.is_some()).await {
            let Some(req) = &resume else { return };
            recovering(true);
            let deadline = Instant::now() + GRACE;
            let mut delay = Duration::from_millis(250);
            loop {
                tokio::select! {
                    _ = wire.tx.closed() => return,
                    _ = tokio::time::sleep_until(deadline) => return,
                    _ = tokio::time::sleep(delay) => {}
                }
                delay = (delay * 2).min(Duration::from_secs(5));
                match timeout(Duration::from_secs(6), tokio_tungstenite::connect_async(req.clone())).await {
                    Ok(Ok((next, response))) if response.headers().get(HEADER) == req.headers().get(HEADER) => {
                        ws = next;
                        recovering(false);
                        break;
                    }
                    Ok(Ok(_)) => return,
                    Ok(Err(tokio_tungstenite::tungstenite::Error::Http(r))) if r.status().is_client_error() => return,
                    _ => {}
                }
            }
        }
    });
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn lost_ack_does_not_repeat_a_request() {
        let (tx, mut rx) = crate::line_queue::channel();
        let mut peer = Replay::default();
        for _ in 0..2 {
            assert_eq!(peer.accept("1\nsession/prompt", &tx).await, Ok(Some("0\n1".into())));
        }
        assert_eq!(rx.recv().await.unwrap(), "session/prompt");
        assert!(futures_util::FutureExt::now_or_never(rx.recv()).is_none());
        assert!(peer.accept("3\ngap", &tx).await.is_err());
    }
}

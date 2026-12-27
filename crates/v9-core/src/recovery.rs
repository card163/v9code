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
/// How long a dropped connection may stay away and still get its session back. A locked or sleeping computer
/// drops every socket; 2 minutes was less than a coffee break, and the proxy had already ended the agent by then.
pub const GRACE: Duration = Duration::from_secs(30 * 60);
/// A heartbeat tick this much later than its 15s: the computer slept in between.
const SLEEP_GAP: Duration = Duration::from_secs(45);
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
        // the wall clock goes on while the computer sleeps, and the monotonic clock may not: a tick that comes
        // much later than 15s by the wall clock means the computer slept, and its socket is dead
        let mut last_tick = std::time::SystemTime::now();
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
                    let now = std::time::SystemTime::now();
                    let gap = now.duration_since(last_tick).unwrap_or_default();
                    last_tick = now;
                    if gap >= SLEEP_GAP { return true; }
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
            // 大的一帧（带图片的提示）要发更久：在 12 秒之外，按至少每秒 64 KB 的上行速度再给时间。
            // 固定 12 秒时，慢上行发不完就当连接断了，重连后又从头重发同一帧，永远发不完。
            let size = if let Message::Text(t) = &outgoing { t.len() } else { 0 };
            let sent_at = Instant::now();
            if !matches!(timeout(send_limit(size), ws.send(outgoing)).await, Ok(Ok(()))) {
                return true;
            }
            // 发这一帧用了很久，期间没有读，也就没有听到对方：对方并没有沉默，别让下面的心跳检查把这段时间算成它沉默
            if sent_at.elapsed() > Duration::from_secs(5) {
                heard = Instant::now();
                last_tick = std::time::SystemTime::now();
            }
        }
    }
}

/// 发出一帧最多等多久：12 秒，加上按每秒 64 KB 算出来的发送时间。
pub fn send_limit(bytes: usize) -> Duration {
    Duration::from_secs(12) + Duration::from_millis(bytes as u64 * 1000 / (64 * 1024))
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
    #[test]
    fn a_big_frame_gets_time_to_be_sent() {
        assert_eq!(send_limit(0), Duration::from_secs(12));
        assert!(send_limit(100) < Duration::from_millis(12_010));
        // a prompt with two pictures: 4 MB takes a minute at 64 KB/s
        assert_eq!(send_limit(4 << 20), Duration::from_secs(12 + 64));
    }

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

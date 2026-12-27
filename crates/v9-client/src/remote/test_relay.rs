/// A platform's tunnel on localhost: it takes two connections to `/ws/tunnel/t1`, keeps what one sends until
/// the other is there, copies binary frames across, and closes the other end when one leaves.
/// What a hostile platform does to each frame it carries.
type Tamper = fn(Vec<u8>) -> Vec<u8>;

pub(crate) struct Relay {
    pub(crate) base: String,
    pub(crate) auth: Arc<Mutex<Vec<String>>>,
    /// Applied to every frame crossing: lets a test play a hostile platform.
    tamper: Arc<Mutex<Option<Tamper>>>,
}

pub(crate) fn relay() -> Relay {
    use tokio_tungstenite::tungstenite::Message;
    type Slot = Option<tokio::sync::mpsc::UnboundedSender<Message>>;
    #[derive(Default)]
    struct State {
        senders: [Slot; 2],
        backlog: [Vec<Message>; 2],
        taken: usize,
    }
    let std_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std_listener.set_nonblocking(true).unwrap();
    let out = Relay { base: format!("http://{}", std_listener.local_addr().unwrap()), auth: Arc::default(), tamper: Arc::default() };
    let (auth, tamper) = (out.auth.clone(), out.tamper.clone());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            use futures_util::{SinkExt, StreamExt};
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let state = Arc::new(Mutex::new(State::default()));
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let (state, auth, tamper) = (state.clone(), auth.clone(), tamper.clone());
                tokio::spawn(async move {
                    let seen = auth.clone();
                    let check = move |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                        seen.lock().unwrap().push(format!("{} {}", request.uri().path(), request.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("")));
                        Ok(response)
                    };
                    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, check).await else { return };
                    let (mut sink, mut stream) = socket.split();
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
                    let me = {
                        let mut s = state.lock().unwrap();
                        let me = s.taken;
                        s.taken += 1;
                        for m in std::mem::take(&mut s.backlog[me]) {
                            let _ = tx.send(m);
                        }
                        s.senders[me] = Some(tx);
                        me
                    };
                    tokio::spawn(async move {
                        while let Some(m) = rx.recv().await {
                            let close = matches!(m, Message::Close(_));
                            if sink.send(m).await.is_err() || close {
                                break;
                            }
                        }
                    });
                    while let Some(Ok(message)) = stream.next().await {
                        let message = match message {
                            Message::Binary(b) => {
                                let bytes = match *tamper.lock().unwrap() {
                                    Some(f) => f(b.to_vec()),
                                    None => b.to_vec(),
                                };
                                Message::binary(bytes)
                            }
                            Message::Close(_) => break,
                            _ => continue,
                        };
                        let mut s = state.lock().unwrap();
                        match &s.senders[1 - me] {
                            Some(peer) => {
                                let _ = peer.send(message);
                            }
                            None => s.backlog[1 - me].push(message),
                        }
                    }
                    let s = state.lock().unwrap();
                    if let Some(peer) = &s.senders[1 - me] {
                        let _ = peer.send(Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame { code: 1000u16.into(), reason: "peer closed".into() })));
                    }
                });
            }
        });
    });
    out
}

fn bound() -> Bound {
    Bound { tunnel: "t1".into(), controller: "dev-a".into(), controlled: "dev-b".into() }
}

fn end(relay: &Relay, token: &str) -> pipe::Pipe {
    pipe::open(&relay.base, token, "t1", Arc::new(|| {}))
}


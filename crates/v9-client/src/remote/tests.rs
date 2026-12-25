use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::channel::{Bound, Channel, Event};
use super::pipe;
use super::proto::{ThreadMeta, ToHost, ToViewer};
use super::secure::Identity;
use super::sync::{apply, Sent};
use crate::model::{Item, OptionRow, ToolItem};

// ------------------------------------------------------------------- sync

fn tool(id: &str, status: &str) -> Item {
    Item::Tool(ToolItem { context: Default::default(), id: id.into(), title: format!("tool {id}"), kind: "execute".into(), status: status.into(), text: String::new() })
}

fn permission(req: &str, answer: Option<&str>) -> Item {
    Item::Permission { req: req.into(), title: "Run it?".into(), options: vec![OptionRow { id: "y".into(), name: "Yes".into(), kind: "allow".into() }], answer: answer.map(String::from) }
}

/// Sends `now` through `sent` and applies every part to `viewer`.
fn sync(sent: &mut Sent, viewer: &mut Vec<Item>, now: &[Item]) -> usize {
    let parts = sent.diff(now);
    let n = parts.len();
    for (from, len, items) in parts {
        apply(viewer, from, len, items).expect("parts follow each other");
    }
    assert_eq!(viewer, now);
    n
}

#[test]
fn a_conversation_is_kept_equal_through_every_kind_of_change() {
    let (mut sent, mut viewer, mut host) = (Sent::default(), Vec::new(), Vec::new());
    assert_eq!(sync(&mut sent, &mut viewer, &host), 0, "nothing to say about nothing");

    host.push(Item::User("fix the cache".into()));
    assert_eq!(sync(&mut sent, &mut viewer, &host), 1);
    assert_eq!(sync(&mut sent, &mut viewer, &host), 0, "nothing changed, nothing sent");

    // the reply grows in place, a tool starts and ends, a permission is asked and answered
    host.push(Item::Agent("Looking".into()));
    sync(&mut sent, &mut viewer, &host);
    for text in ["Looking at", "Looking at the cache module"] {
        host[1] = Item::Agent(text.into());
        assert_eq!(sync(&mut sent, &mut viewer, &host), 1);
    }
    host.push(tool("1", "running"));
    sync(&mut sent, &mut viewer, &host);
    host[2] = tool("1", "completed");
    sync(&mut sent, &mut viewer, &host);
    host.push(permission("p1", None));
    sync(&mut sent, &mut viewer, &host);
    host[3] = permission("p1", Some("Yes"));
    sync(&mut sent, &mut viewer, &host);

    // an edit in the middle resends from there; a cut sends only the cut
    host[1] = Item::Agent("rewritten".into());
    sync(&mut sent, &mut viewer, &host);
    host.truncate(2);
    let parts = sent.diff(&host);
    assert_eq!(parts, vec![(2, 2, vec![])], "a shorter conversation is one empty part");
    for (from, len, items) in parts {
        apply(&mut viewer, from, len, items).unwrap();
    }
    assert_eq!(viewer, host);

    // a fresh start (the viewer asked again) sends all of it
    sent.reset();
    assert_eq!(sent.diff(&host).len(), 1);
}

#[test]
fn a_long_conversation_goes_in_parts_that_each_follow_the_last() {
    let (mut sent, mut viewer) = (Sent::default(), Vec::new());
    let big = "x".repeat(400_000);
    let host: Vec<Item> = (0..10).map(|n| Item::Agent(format!("{n}{big}"))).collect();
    let parts = sent.diff(&host);
    assert!(parts.len() >= 3, "4 MB went as {} parts", parts.len());
    let size = |p: &(usize, usize, Vec<Item>)| serde_json::to_string(&p.2).unwrap().len();
    assert!(parts.iter().all(|p| size(p) <= 1_500_000), "no part is huge");
    assert!(parts.iter().all(|p| p.1 == 10), "every part says how long the whole is");
    let mut next = 0;
    for (from, len, items) in parts {
        assert_eq!(from, next, "each part starts where the last ended");
        next = from + items.len();
        apply(&mut viewer, from, len, items).unwrap();
    }
    assert_eq!(viewer, host);
}

#[test]
fn a_lost_part_is_noticed() {
    let mut viewer = vec![Item::User("a".into())];
    // a part for item 5 when only one is there
    assert!(apply(&mut viewer, 5, 6, vec![Item::Agent("x".into())]).is_err());
    assert_eq!(viewer.len(), 1, "nothing was changed by the bad part");
    // lying about the length cannot make the copy longer than the host says
    apply(&mut viewer, 0, 1, vec![Item::User("a".into()), Item::User("b".into())]).unwrap();
    assert_eq!(viewer.len(), 1);
    assert!(apply(&mut viewer, 3, 2, vec![]).is_err(), "from beyond len");
}

#[test]
fn many_random_edits_always_converge() {
    // a small deterministic generator: the test must not depend on luck
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let (mut sent, mut viewer, mut host) = (Sent::default(), Vec::<Item>::new(), Vec::<Item>::new());
    for step in 0..400 {
        match (next(6), host.len()) {
            (0, _) | (_, 0) => host.push(Item::Agent(format!("m{step}"))),
            (1, _) => host.push(tool(&step.to_string(), if next(2) == 0 { "running" } else { "completed" })),
            (2, n) => host[n - 1] = Item::Agent(format!("grown {step}")),
            (3, n) => host[next(n)] = permission(&step.to_string(), Some("Yes")),
            (4, n) => host.truncate(next(n + 1)),
            (_, n) => {
                let at = next(n);
                host.insert(at, Item::Notice(format!("n{step}")));
            }
        }
        if next(3) != 0 {
            sync(&mut sent, &mut viewer, &host);
        }
    }
    sync(&mut sent, &mut viewer, &host);
}

// ------------------------------------------------------------------ proto

#[test]
fn messages_have_a_stable_shape() {
    let send = ToHost::Send { thread: "t1".into(), text: "hi".into() };
    let wire = serde_json::to_value(&send).unwrap();
    assert_eq!(wire, json!({ "t": "send", "thread": "t1", "text": "hi" }));
    assert_eq!(serde_json::from_value::<ToHost>(wire).unwrap(), send);

    let answer = ToHost::Answer { thread: "t".into(), req: "r".into(), option: None };
    assert_eq!(serde_json::to_value(&answer).unwrap(), json!({ "t": "answer", "thread": "t", "req": "r", "option": null }));

    let meta = ThreadMeta { id: "t1".into(), title: "Cache".into(), project: Some("api".into()), agent: "Claude".into(), live: true, busy: false, connecting: false, ..Default::default() };
    let welcome = ToViewer::Welcome { version: 1, name: "Office PC".into(), threads: vec![meta], projects: Vec::new() };
    let back: ToViewer = serde_json::from_str(&serde_json::to_string(&welcome).unwrap()).unwrap();
    assert_eq!(back, welcome);

    let items = ToViewer::Items { thread: "t1".into(), from: 0, len: 2, items: vec![Item::User("a".into()), permission("p", None)] };
    let back: ToViewer = serde_json::from_str(&serde_json::to_string(&items).unwrap()).unwrap();
    assert_eq!(back, items);

    // what a newer peer might add is not an error for unknown fields, but an unknown message is
    assert!(serde_json::from_str::<ToHost>(r#"{"t":"watch","thread":"x","later":1}"#).is_ok());
    assert!(serde_json::from_str::<ToHost>(r#"{"t":"format_disk"}"#).is_err());
}

// ---------------------------------------------------------- relay + channel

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

/// Polls both channels until `done`, collecting what each reported.
fn run(a: &mut Channel, b: &mut Channel, mut done: impl FnMut(&[Event], &[Event]) -> bool) -> (Vec<Event>, Vec<Event>) {
    let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
    let until = Instant::now() + Duration::from_secs(8);
    while !done(&got_a, &got_b) {
        assert!(Instant::now() < until, "timed out; a: {got_a:?}, b: {got_b:?}");
        got_a.extend(a.poll());
        got_b.extend(b.poll());
        std::thread::sleep(Duration::from_millis(5));
    }
    (got_a, got_b)
}

fn connected() -> (Relay, Channel, Channel, Identity, Identity) {
    let relay = relay();
    let (a, b) = (Identity::generate(), Identity::generate());
    let controller = Channel::controller(end(&relay, "tok-a"), a.clone(), b.public_bytes(), bound()).unwrap();
    let controlled = Channel::controlled(end(&relay, "tok-b"), b.clone(), a.public_bytes(), bound());
    (relay, controller, controlled, a, b)
}

fn text(events: &[Event]) -> Vec<&str> {
    events.iter().filter_map(|e| if let Event::Message(m) = e { Some(m.as_str()) } else { None }).collect()
}

#[test]
fn two_devices_shake_hands_through_the_relay_and_talk() {
    let (relay, mut controller, mut controlled, a, b) = connected();
    let (got_a, got_b) = run(&mut controller, &mut controlled, |x, y| x.contains(&Event::Ready(b.public_bytes())) && y.contains(&Event::Ready(a.public_bytes())));
    assert!(controller.is_ready() && controlled.is_ready());
    assert_eq!(got_a.len() + got_b.len(), 2);

    let hello = serde_json::to_string(&ToHost::Hello { version: 1, name: "MacBook".into() }).unwrap();
    assert!(controller.send(&hello));
    let (_, got_b) = run(&mut controller, &mut controlled, |_, y| !text(y).is_empty());
    assert_eq!(text(&got_b), vec![hello.as_str()]);
    assert!(controlled.send("{\"t\":\"bye\",\"reason\":\"done\"}"));
    let (got_a, _) = run(&mut controller, &mut controlled, |x, _| !text(x).is_empty());
    assert_eq!(text(&got_a), vec!["{\"t\":\"bye\",\"reason\":\"done\"}"]);

    // each end used its own token, on the tunnel it was given
    let seen = relay.auth.lock().unwrap().clone();
    assert!(seen.contains(&"/ws/tunnel/t1 Bearer tok-a".to_string()) && seen.contains(&"/ws/tunnel/t1 Bearer tok-b".to_string()), "{seen:?}");
}

#[test]
fn a_big_message_and_many_small_ones_arrive_whole_and_in_order() {
    let (_relay, mut controller, mut controlled, _, _) = connected();
    let until = Instant::now() + Duration::from_secs(8);
    while !(controller.is_ready() && controlled.is_ready()) {
        assert!(Instant::now() < until);
        controller.poll();
        controlled.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let big = "é".repeat(2_000_000); // 4 MB of UTF-8
    assert!(controller.send(&big));
    for n in 0..20 {
        assert!(controller.send(&format!("small {n}")));
    }
    let mut got = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while got.len() < 21 {
        assert!(Instant::now() < until, "got {}", got.len());
        for e in controlled.poll() {
            if let Event::Message(m) = e {
                got.push(m);
            }
        }
        controller.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(got[0], big);
    assert_eq!(got[20], "small 19");
}

#[test]
fn the_controlled_end_may_connect_after_the_controller_has_spoken() {
    let relay = relay();
    let (a, b) = (Identity::generate(), Identity::generate());
    let mut controller = Channel::controller(end(&relay, "tok-a"), a.clone(), b.public_bytes(), bound()).unwrap();
    std::thread::sleep(Duration::from_millis(400)); // the first message waits in the relay
    let mut controlled = Channel::controlled(end(&relay, "tok-b"), b.clone(), a.public_bytes(), bound());
    run(&mut controller, &mut controlled, |x, y| !x.is_empty() && !y.is_empty());
    assert!(controller.is_ready() && controlled.is_ready());
}

#[test]
fn a_caller_with_an_unexpected_key_is_refused_and_both_ends_learn_it() {
    let relay = relay();
    let (a, b, other) = (Identity::generate(), Identity::generate(), Identity::generate());
    let mut controller = Channel::controller(end(&relay, "tok-a"), a.clone(), b.public_bytes(), bound()).unwrap();
    // the platform told the controlled device that the caller has another key
    let mut controlled = Channel::controlled(end(&relay, "tok-b"), b.clone(), other.public_bytes(), bound());
    let (got_a, got_b) = run(&mut controller, &mut controlled, |x, y| matches!(x.last(), Some(Event::Closed(_))) && matches!(y.last(), Some(Event::Closed(_))));
    assert!(!controller.is_ready() && !controlled.is_ready());
    assert!(matches!(got_b.last(), Some(Event::Closed(reason)) if reason.contains("key")), "{got_b:?}");
    assert!(!got_a.iter().any(|e| matches!(e, Event::Ready(_))));
    assert!(!controlled.send("nothing goes out on a dead channel"));
}

#[test]
fn a_platform_that_alters_frames_ends_the_session() {
    let (relay, mut controller, mut controlled, _, _) = connected();
    let until = Instant::now() + Duration::from_secs(8);
    while !(controller.is_ready() && controlled.is_ready()) {
        assert!(Instant::now() < until);
        controller.poll();
        controlled.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    *relay.tamper.lock().unwrap() = Some(|mut frame| {
        let last = frame.len() - 1;
        frame[last] ^= 0x55;
        frame
    });
    assert!(controller.send("{\"t\":\"send\",\"thread\":\"t\",\"text\":\"rm -rf /\"}"));
    let (_, got_b) = run(&mut controller, &mut controlled, |_, y| !y.is_empty());
    assert!(matches!(got_b.last(), Some(Event::Closed(_))), "an altered frame must never be taken as a message: {got_b:?}");
    assert!(text(&got_b).is_empty());
}

#[test]
fn one_end_leaving_is_told_to_the_other() {
    let (_relay, mut controller, mut controlled, _, _) = connected();
    let until = Instant::now() + Duration::from_secs(8);
    while !(controller.is_ready() && controlled.is_ready()) {
        assert!(Instant::now() < until);
        controller.poll();
        controlled.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    controller.close();
    let (_, got_b) = run(&mut controller, &mut controlled, |_, y| !y.is_empty());
    assert_eq!(got_b, vec![Event::Closed(crate::i18n::tr("The other device disconnected").to_string())]);
}

#[test]
fn an_unreachable_platform_is_a_closed_channel_not_a_hang() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let relay = Relay { base: format!("http://127.0.0.1:{port}"), auth: Arc::default(), tamper: Arc::default() };
    let (a, b) = (Identity::generate(), Identity::generate());
    let mut controller = Channel::controller(end(&relay, "t"), a, b.public_bytes(), bound()).unwrap();
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        assert!(Instant::now() < until);
        if let Some(Event::Closed(reason)) = controller.poll().pop() {
            assert_eq!(reason, crate::i18n::tr("Cannot reach the platform"));
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ------------------------------------------------------------- the request

/// Answers one request with `status` and `body`, returning what it was sent.
fn answer_once(status: u16, body: Value) -> (String, Arc<Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(String::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        let mut line = String::new();
        let mut length = 0;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap_or(0);
            }
            head.push_str(&line);
        }
        let mut payload = vec![0u8; length];
        let _ = reader.read_exact(&mut payload);
        *log.lock().unwrap() = format!("{head}\n{}", String::from_utf8_lossy(&payload));
        let body = body.to_string();
        let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    (base, seen)
}

#[test]
fn asking_for_a_tunnel_gives_the_id_and_the_targets_key_or_a_reason() {
    let (base, seen) = answer_once(200, json!({ "tunnel": "t-9", "ws": "/ws/tunnel/t-9", "expires_in": 120, "peer_public_key": "KEY" }));
    let created = super::create_tunnel(&base, "v9p_tok", "dev-b", "acp").unwrap();
    assert_eq!((created.tunnel.as_str(), created.peer_public_key.as_str()), ("t-9", "KEY"));
    let seen = seen.lock().unwrap().clone();
    assert!(seen.starts_with("POST /api/tunnels") && seen.to_lowercase().contains("authorization: bearer v9p_tok"), "{seen}");
    assert!(seen.contains("\"to\":\"dev-b\"") && seen.contains("\"purpose\":\"acp\""));

    let (base, _) = answer_once(409, json!({ "error": "device_offline", "message": "that device is offline" }));
    assert_eq!(super::create_tunnel(&base, "t", "dev-b", "acp"), Err(crate::i18n::tr("That device is offline").to_string()));
    let (base, _) = answer_once(409, json!({ "error": "no_device_key", "message": "x" }));
    assert!(super::create_tunnel(&base, "t", "dev-b", "acp").unwrap_err().contains(crate::i18n::tr("Both devices need")));
    // an answer without what is needed is an error, not a panic
    let (base, _) = answer_once(200, json!({ "tunnel": "t" }));
    assert!(super::create_tunnel(&base, "t", "dev-b", "acp").is_err());
}

// ------------------------------------------------------- the real platform

/// Two devices of one account control each other through a running platform: the key directory, the
/// notification, the real relay, the encrypted handshake and the conversation sync.
/// `V9_TEST_PLATFORM=http://127.0.0.1:8781 cargo test -p v9-client --lib real_platform_control -- --ignored`, with the
/// platform started on a scratch database with `V9P_PASSWORD_AUTH=true` (this makes the account by password).
#[test]
#[ignore = "needs a platform on a scratch database: set V9_TEST_PLATFORM"]
fn real_platform_control() {
    use crate::account::{request, Account};
    use crate::model::{Connection, State, Thread};
    use crate::remote::manager::{HostCmd, Link, Manager, Op, OpKind, Peer, Status};

    let base = std::env::var("V9_TEST_PLATFORM").expect("V9_TEST_PLATFORM").trim_end_matches('/').to_string();
    let email = format!("control-{}@example.com", uuid::Uuid::new_v4().simple());
    let (key_a, key_b) = (Identity::generate(), Identity::generate());
    let sign_in = |path: &str, name: &str, id: &Identity| -> (String, String) {
        let device = json!({ "client_key": format!("v9-{}", uuid::Uuid::new_v4().simple()), "name": name, "platform": "test", "app_version": "0", "kind": "client", "public_key": id.public });
        let reply = request(&base, "POST", path, None, Some(&json!({ "email": email, "password": "a long test password", "device": device }))).unwrap();
        assert_eq!(reply.status, 200, "{}", reply.body);
        (reply.body["token"].as_str().unwrap().to_string(), reply.body["device"]["id"].as_str().unwrap().to_string())
    };
    let (token_a, dev_a) = sign_in("/api/auth/register", "MacBook", &key_a);
    let (token_b, dev_b) = sign_in("/api/auth/login", "Office PC", &key_b);

    // two windows' accounts, signed in as those devices
    let account = |token: &str, device: &str, id: &Identity, label: &str| -> Account {
        let path = std::env::temp_dir().join(format!("v9-real-{label}-{}.account.json", uuid::Uuid::new_v4().simple()));
        let saved = json!({ "client_key": "k-123456789", "token": token, "device_id": device, "user": { "id": 1, "display_name": "Test" }, "avatar_cached_for": "", "identity": id, "peers": {} });
        std::fs::write(&path, saved.to_string()).unwrap();
        Account::load_from(path, base.clone(), Arc::new(|| {}))
    };
    let (mut acc_a, mut acc_b) = (account(&token_a, &dev_a, &key_a, "a"), account(&token_b, &dev_b, &key_b, "b"));
    let until = Instant::now() + Duration::from_secs(10);
    while !(acc_a.is_online() && acc_b.is_online() && acc_a.devices().iter().any(|d| d.id == dev_b && d.online)) {
        assert!(Instant::now() < until, "devices never came online");
        acc_a.poll();
        acc_b.poll();
        std::thread::sleep(Duration::from_millis(20));
    }
    let listed = acc_a.devices().iter().find(|d| d.id == dev_b).unwrap().clone();
    assert_eq!(listed.public_key.as_deref(), Some(key_b.public.as_str()), "the directory has the controlled device's key");

    // A asks for a tunnel; B is told, with A's key
    let created = crate::remote::create_tunnel(&base, &token_a, &dev_b, "acp").unwrap();
    assert_eq!(created.peer_public_key, key_b.public);
    let until = Instant::now() + Duration::from_secs(10);
    let call = loop {
        acc_a.poll();
        acc_b.poll();
        if let Some(call) = acc_b.take_incoming().pop() {
            break call;
        }
        assert!(Instant::now() < until, "B was never told");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!((call.tunnel.as_str(), call.from.as_str(), call.from_public_key.as_str()), (created.tunnel.as_str(), dev_a.as_str(), key_a.public.as_str()));

    // the sessions, over the real relay
    let link = |token: &str, device: &str, name: &str, id: &Identity| Link { base: base.clone(), token: token.into(), me: id.clone(), device: device.into(), name: name.into(), repaint: Arc::new(|| {}) };
    let (mut viewer, mut host) = (Manager::default(), Manager::default());
    let mut viewer_state = State::default();
    let mut host_state = State::default();
    host_state.connections.push(Connection { id: "c".into(), name: "Claude".into(), address: "h:1".into(), token: "t".into(), agent: String::new() });
    let mut thread = Thread::default();
    (thread.id, thread.title, thread.connection, thread.items) = ("t1".into(), "Fix the cache".into(), "c".into(), vec![Item::User("fix it".into()), Item::Agent("on it".into())]);
    host_state.threads.push(thread);
    host.open_host(&link(&token_b, &dev_b, "Office PC", &key_b), Peer { id: dev_a.clone(), name: call.from_name.clone(), key: key_a.public_bytes() }, &call.tunnel);
    viewer.open_viewer(&link(&token_a, &dev_a, "MacBook", &key_a), Peer { id: dev_b.clone(), name: "Office PC".into(), key: key_b.public_bytes() }, &created.tunnel, &mut viewer_state).unwrap();

    let mirror = crate::remote::manager::mirror_id(&dev_b, "t1");
    let mut commands = Vec::new();
    let (_, ops) = viewer.routes();
    let until = Instant::now() + Duration::from_secs(15);
    let mut sent = false;
    loop {
        viewer.tick_viewers(&mut viewer_state);
        commands.extend(host.tick_hosts(&host_state, None));
        if viewer_state.thread(&mirror).is_some() && viewer_state.selected.as_deref() != Some(mirror.as_str()) {
            viewer_state.selected = Some(mirror.clone());
        }
        if viewer_state.thread(&mirror).is_some_and(|t| t.items.len() == 2) && !sent {
            sent = true;
            ops.send(Op { mirror: mirror.clone(), what: OpKind::Send("run the tests".into()) }).unwrap();
            host_state.thread_mut("t1").unwrap().items.push(Item::Agent("more from the agent".into()));
        }
        if sent && !commands.is_empty() && viewer_state.thread(&mirror).is_some_and(|t| t.items.len() == 3) {
            break;
        }
        assert!(Instant::now() < until, "stuck: viewer {:?}, host {:?}, commands {commands:?}", viewer.viewers().iter().map(|v| &v.status).collect::<Vec<_>>(), host.hosts().iter().map(|h| &h.status).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(commands, vec![HostCmd::Send { thread: "t1".into(), text: "run the tests".into() }]);
    assert_eq!(viewer_state.thread(&mirror).unwrap().items, host_state.thread("t1").unwrap().items);
    assert_eq!(viewer.viewers()[0].status, Status::Live);

    // the platform kept a record and it never saw the words (that is checked on the wire by the tests above)
    let history = request(&base, "GET", "/api/tunnels", Some(&token_a), None).unwrap();
    assert_eq!(history.body["active"].as_array().unwrap().len(), 1, "{}", history.body);
    println!("controlled {dev_b} from {dev_a} through the real platform");
    viewer.close_viewer(&dev_b, &mut viewer_state);
    std::thread::sleep(Duration::from_millis(500));
    let history = request(&base, "GET", "/api/tunnels", Some(&token_a), None).unwrap();
    assert_eq!(history.body["active"].as_array().unwrap().len(), 0);
    assert!(history.body["recent"][0]["bytes_ab"].as_u64().unwrap() > 0, "bytes were counted: {}", history.body);
}

// ------------------------------------------------------------------- direct

mod direct_link {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::super::direct::{Direct, Event, Offer, Options, Role};

    fn options(timeout: Duration) -> Options {
        Options { stun: Box::new(Vec::new), loopback: true, timeout }
    }

    fn repaint() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    fn wait<T>(what: &str, mut poll: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(found) = poll() {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}");
    }

    fn local(d: &Direct) -> Offer {
        wait("the local offer", || match d.try_recv() {
            Some(Event::Local(offer)) => Some(offer),
            Some(other) => panic!("unexpected {other:?}"),
            None => None,
        })
    }

    fn up(d: &Direct) {
        wait("the connection", || match d.try_recv() {
            Some(Event::Up) => Some(()),
            Some(Event::Failed(why)) => panic!("failed: {why}"),
            _ => None,
        })
    }

    fn frame(d: &Direct) -> Vec<u8> {
        wait("a frame", || match d.try_recv() {
            Some(Event::Frame(f)) => Some(f),
            _ => None,
        })
    }

    #[test]
    fn two_devices_connect_and_swap_frames_in_order() {
        let controller = Direct::start(Role::Controller, None, options(Duration::from_secs(10)), repaint());
        let offer = local(&controller);
        assert!(!offer.token.is_empty() && !offer.addrs.is_empty());
        let controlled = Direct::start(Role::Controlled, Some(offer), options(Duration::from_secs(10)), repaint());
        let answer = local(&controlled);
        assert!(answer.token.is_empty(), "only the controller picks the token");
        controller.set_peer(answer);
        up(&controller);
        up(&controlled);

        for i in 0..50u8 {
            controller.send(vec![i; 1000 + i as usize]);
        }
        controlled.send(b"hello back".to_vec());
        for i in 0..50u8 {
            assert_eq!(frame(&controlled), vec![i; 1000 + i as usize]);
        }
        assert_eq!(frame(&controller), b"hello back");
        // a large frame
        controller.send(vec![9u8; 900_000]);
        assert_eq!(frame(&controlled).len(), 900_000);

        controller.close();
        wait("the other end to notice", || match controlled.try_recv() {
            Some(Event::Down(_)) => Some(()),
            _ => None,
        });
    }

    #[test]
    fn a_device_with_the_wrong_certificate_or_token_is_not_connected() {
        // the controller is told a fingerprint that is not the controlled device's: it refuses
        let controller = Direct::start(Role::Controller, None, options(Duration::from_secs(3)), repaint());
        let offer = local(&controller);
        let controlled = Direct::start(Role::Controlled, Some(offer), options(Duration::from_secs(3)), repaint());
        let mut answer = local(&controlled);
        answer.fp = "00".repeat(32);
        controller.set_peer(answer);
        wait("the controller to give up", || match controller.try_recv() {
            Some(Event::Failed(_)) => Some(()),
            Some(Event::Up) => panic!("connected to a device that is not the one"),
            _ => None,
        });
        wait("the controlled device to give up", || match controlled.try_recv() {
            Some(Event::Failed(_)) => Some(()),
            Some(Event::Up) => panic!("let a stranger in"),
            _ => None,
        });
    }
}

mod direct_channel {
    use super::*;
    use crate::remote::channel::Upgrade;
    use crate::remote::direct;

    fn upgrade() -> Upgrade {
        Upgrade {
            options: Arc::new(|| direct::Options { stun: Box::new(Vec::new), loopback: true, timeout: Duration::from_secs(10) }),
            repaint: Arc::new(|| {}),
        }
    }

    #[test]
    fn a_session_moves_from_the_relay_to_a_direct_route_without_losing_or_reordering_a_message() {
        let relay = relay();
        let (a, b) = (Identity::generate(), Identity::generate());
        let mut controller = Channel::controller(end(&relay, "tok-a"), a.clone(), b.public_bytes(), bound()).unwrap().with_direct(upgrade());
        let mut controlled = Channel::controlled(end(&relay, "tok-b"), b.clone(), a.public_bytes(), bound()).with_direct(upgrade());

        // both ways, all the time, while the route changes in the middle
        let (mut next_a, mut next_b, mut got_a, mut got_b) = (0usize, 0usize, Vec::new(), Vec::new());
        let mut announced = (false, false);
        let until = Instant::now() + Duration::from_secs(20);
        while !(controller.is_direct() && controlled.is_direct() && got_a.len() >= 400 && got_b.len() >= 400) {
            assert!(Instant::now() < until, "direct: {} {}, got {} {}", controller.is_direct(), controlled.is_direct(), got_a.len(), got_b.len());
            if controller.is_ready() && next_a < 400 {
                assert!(controller.send(&format!("a{next_a}")));
                next_a += 1;
            }
            if controlled.is_ready() && next_b < 400 {
                assert!(controlled.send(&format!("b{next_b}")));
                next_b += 1;
            }
            for e in controller.poll() {
                match e {
                    Event::Message(m) => got_a.push(m),
                    Event::Direct(true) => announced.0 = true,
                    Event::Closed(why) => panic!("controller closed: {why}"),
                    _ => {}
                }
            }
            for e in controlled.poll() {
                match e {
                    Event::Message(m) => got_b.push(m),
                    Event::Direct(true) => announced.1 = true,
                    Event::Closed(why) => panic!("controlled closed: {why}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert_eq!(announced, (true, true));
        assert_eq!(got_b, (0..400).map(|n| format!("a{n}")).collect::<Vec<_>>());
        assert_eq!(got_a, (0..400).map(|n| format!("b{n}")).collect::<Vec<_>>());

        // the platform is no longer needed: whatever it does to frames now changes nothing
        *relay.tamper.lock().unwrap() = Some(|mut frame| {
            let last = frame.len() - 1;
            frame[last] ^= 0x55;
            frame
        });
        assert!(controller.send("still here"));
        let (_, got) = run(&mut controller, &mut controlled, |_, y| text(y).contains(&"still here"));
        assert!(!got.iter().any(|e| matches!(e, Event::Closed(_))));
    }

    #[test]
    fn an_end_without_the_feature_just_keeps_the_relay() {
        let relay = relay();
        let (a, b) = (Identity::generate(), Identity::generate());
        let mut controller = Channel::controller(end(&relay, "tok-a"), a.clone(), b.public_bytes(), bound()).unwrap().with_direct(upgrade());
        let mut controlled = Channel::controlled(end(&relay, "tok-b"), b.clone(), a.public_bytes(), bound());
        run(&mut controller, &mut controlled, |x, y| x.contains(&Event::Ready(b.public_bytes())) && y.contains(&Event::Ready(a.public_bytes())));
        assert!(controller.send("hello"));
        let (_, got) = run(&mut controller, &mut controlled, |_, y| text(y).contains(&"hello"));
        assert_eq!(text(&got), vec!["hello"], "the offer is not shown to the application");
        std::thread::sleep(Duration::from_millis(500));
        controller.poll();
        assert!(!controller.is_direct());
        assert!(controller.send("again") && run(&mut controller, &mut controlled, |_, y| text(y).contains(&"again")).1.len() == 1);
    }
}

mod typing {
    use super::*;
    use crate::model::{Connection, State, Thread};
    use crate::remote::manager::{mirror_id, HostCmd, Link, Manager, Peer};

    #[test]
    fn what_is_typed_in_a_copy_shows_on_the_host_as_it_is_typed_and_ends_when_it_is_cleared() {
        let relay = relay();
        let (a, b) = (Identity::generate(), Identity::generate());
        let link = |token: &str, device: &str, id: &Identity| Link { base: relay.base.clone(), token: token.into(), me: id.clone(), device: device.into(), name: device.into(), repaint: Arc::new(|| {}) };
        let (mut viewer, mut host) = (Manager::default(), Manager::default());
        let (mut viewer_state, mut host_state) = (State::default(), State::default());
        host_state.connections.push(Connection { id: "c".into(), name: "Claude".into(), address: "h:1".into(), token: "t".into(), agent: String::new() });
        let mut thread = Thread::default();
        (thread.id, thread.title, thread.connection) = ("t1".into(), "Fix the cache".into(), "c".into());
        host_state.threads.push(thread);
        host.open_host(&link("tok-b", "dev-b", &b), Peer { id: "dev-a".into(), name: "A".into(), key: a.public_bytes() }, "t1");
        viewer.open_viewer(&link("tok-a", "dev-a", &a), Peer { id: "dev-b".into(), name: "B".into(), key: b.public_bytes() }, "t1", &mut viewer_state).unwrap();
        let mirror = mirror_id("dev-b", "t1");

        let mut got = Vec::new();
        let step = |viewer: &mut Manager, host: &mut Manager, viewer_state: &mut State, typed: &str, want: usize, got: &mut Vec<HostCmd>| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                viewer.tick_viewers(viewer_state);
                got.extend(host.tick_hosts(&host_state, None));
                if viewer_state.thread(&mirror).is_some() {
                    viewer_state.selected = Some(mirror.clone());
                    viewer.viewer_typing(Some(&mirror), typed);
                }
                if got.len() >= want {
                    return;
                }
                assert!(Instant::now() < until, "stuck at {typed:?}: {got:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let draft = |text: &str| HostCmd::Draft { thread: "t1".into(), text: text.into() };
        step(&mut viewer, &mut host, &mut viewer_state, "hel", 1, &mut got);
        assert_eq!(got, vec![draft("hel")]);
        step(&mut viewer, &mut host, &mut viewer_state, "hello 你好", 2, &mut got);
        assert_eq!(got[1], draft("hello 你好"));
        step(&mut viewer, &mut host, &mut viewer_state, "", 3, &mut got);
        assert_eq!(got[2], draft(""), "an emptied box is told too");
        assert_eq!(got.len(), 3);
    }
}

//! Opt-in: resumes a thread against a real ACP agent. It uses that agent's own login and quota
//! (two tiny prompts), so it only runs when asked:
//!
//!     V9_REAL_AGENT=/path/to/claude-agent-acp cargo test -p v9-client --test real_agent -- --ignored --nocapture

use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use v9_client::model::{Connection, Item, State};
use v9_client::runtime::{Backend, Cmd, Out};
use v9_proxy::config::parse_args;

const TOKEN: &str = "0123456789abcdef0123";

fn serve(agent: String) -> std::net::SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let args = ["--token", TOKEN, "--cwd", "/tmp", "--no-collab", "--agent", &format!("Real={agent}")].map(String::from);
            let cfg = Arc::new(parse_args(args, &Default::default()).unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            v9_proxy::serve(listener, cfg, None).await;
        });
    });
    rx.recv().unwrap()
}

fn pump(backend: &Backend, state: &mut State, mut done: impl FnMut(&State) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    while !done(state) {
        assert!(std::time::Instant::now() < deadline, "timed out; items: {:#?}", state.threads.first().map(|t| &t.items));
        if let Ok(Out::Event(e)) = backend.out.recv_timeout(Duration::from_millis(100)) {
            state.apply(e);
        }
    }
}

fn run(backend: &Backend, state: &mut State, thread: &str, text: &str, resume: Option<String>) {
    let link = state.connection("c").unwrap().link();
    let t = state.thread_mut(thread).unwrap();
    t.live = false;
    t.busy = false;
    state.push_user(thread, text);
    backend.send(Cmd::Open { thread: thread.into(), link, cwd: std::env::temp_dir().to_str().unwrap().into(), prompt: Some(text.into()), resume });
    pump(backend, state, |s| {
        let t = s.thread(thread).unwrap();
        t.live && !t.busy
    });
}

fn last_reply(state: &State, thread: &str) -> String {
    state.thread(thread).unwrap().items.iter().rev().find_map(|i| if let Item::Agent(t) = i { Some(t.clone()) } else { None }).unwrap_or_default()
}

#[test]
#[ignore = "talks to a real agent and uses its quota"]
fn a_real_agent_resumes_the_conversation() {
    let agent = std::env::var("V9_REAL_AGENT").expect("set V9_REAL_AGENT to the agent command");
    let addr = serve(agent);
    let mut state = State::default();
    state.connections.push(Connection { id: "c".into(), name: "real".into(), address: addr.to_string(), token: TOKEN.into(), agent: "Real".into() });
    let thread = state.new_thread("c", None);

    let first = Backend::start(Arc::new(|| {}));
    run(&first, &mut state, &thread, "Remember the code word PINEAPPLE. Reply with just: OK", None);
    let session = state.thread(&thread).unwrap().session.clone().expect("session id");
    println!("first run: session {session}, reply {:?}", last_reply(&state, &thread));
    drop(first); // a restart: the connection and the agent process are gone

    let second = Backend::start(Arc::new(|| {}));
    run(&second, &mut state, &thread, "What was the code word? Reply with just the word.", Some(session.clone()));
    let t = state.thread(&thread).unwrap();
    println!("second run: session {:?}, reply {:?}", t.session, last_reply(&state, &thread));
    for i in &t.items {
        if let Item::Notice(n) = i {
            println!("notice: {n}");
        }
    }
    assert_eq!(t.session.as_deref(), Some(session.as_str()), "the same session continued");
    assert!(last_reply(&state, &thread).to_uppercase().contains("PINEAPPLE"), "the agent remembered");
}

#[test]
#[ignore = "talks to a real agent"]
fn a_real_agent_switches_model_and_mode() {
    use v9_core::acp::ChoiceKind;
    let agent = std::env::var("V9_REAL_AGENT").expect("set V9_REAL_AGENT to the agent command");
    let addr = serve(agent);
    let mut state = State::default();
    state.connections.push(Connection { id: "c".into(), name: "real".into(), address: addr.to_string(), token: TOKEN.into(), agent: "Real".into() });
    let thread = state.new_thread("c", None);
    let backend = Backend::start(Arc::new(|| {}));
    let link = state.connection("c").unwrap().link();
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: std::env::temp_dir().to_str().unwrap().into(), prompt: None, resume: None });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().choices.is_empty());
    // no prompt is sent: switching costs no quota
    for kind in [ChoiceKind::Model, ChoiceKind::Effort, ChoiceKind::Mode] {
        let c = state.thread(&thread).unwrap().choices.get(kind).cloned();
        let Some(c) = c else {
            println!("{kind:?}: not offered");
            continue;
        };
        println!("{kind:?}: via {:?}, now {:?}, options {:?}", c.via, c.current, c.options.iter().map(|o| (&o.value, &o.name)).collect::<Vec<_>>());
        let Some(other) = c.options.iter().find(|o| o.value != c.current).cloned() else { continue };
        backend.send(Cmd::SetChoice { thread: thread.clone(), kind, via: c.via.clone(), value: other.value.clone() });
        pump(&backend, &mut state, |s| s.thread(&thread).unwrap().choices.get(kind).is_some_and(|c| c.current == other.value));
        println!("{kind:?}: switched to {:?}", other.name);
    }
    for i in &state.thread(&thread).unwrap().items {
        if let Item::Notice(n) = i {
            panic!("notice: {n}");
        }
    }
}

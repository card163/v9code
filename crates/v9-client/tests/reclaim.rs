//! Closing a thread on the client lets the proxy's agent process go at once: nothing is left running
//! on the server for a conversation nobody has.
//! (Its own test binary: the agents counted are the children of this process.)

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use v9_client::model::{Connection, State};
use v9_client::runtime::{Backend, Cmd, Out};
use v9_proxy::config::parse_args;

const TOKEN: &str = "0123456789abcdef0123";

fn mock_agent() -> String {
    let status = std::process::Command::new(env!("CARGO"))
        .args(["build", "-q", "--offline", "-p", "v9-proxy", "--bin", "v9-mock-agent"])
        .status()
        .expect("run cargo");
    assert!(status.success(), "building the mock agent failed");
    let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{}/../../target", env!("CARGO_MANIFEST_DIR")));
    format!("{target}/debug/v9-mock-agent")
}

fn serve(agent: String, args: &'static str) -> std::net::SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let args = ["--token", TOKEN, "--cwd", "/tmp", "--no-collab", "--agent", &format!("Mock={agent} {args}")].map(String::from);
            let cfg = Arc::new(parse_args(args, &Default::default()).unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            v9_proxy::serve(listener, cfg, None).await;
        });
    });
    rx.recv().unwrap()
}

/// The mock agents the proxy of this test has running: its children, by command name.
fn agents_running() -> usize {
    let me = std::process::id().to_string();
    let out = std::process::Command::new("ps").args(["-axo", "ppid=,command="]).output().expect("run ps");
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.split_whitespace().next() == Some(me.as_str()) && l.contains("v9-mock-agent")).count()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn thread_on(backend: &Backend, state: &mut State, addr: std::net::SocketAddr) -> String {
    if state.connections.is_empty() {
        state.connections.push(Connection { id: "c".into(), name: "mock".into(), address: addr.to_string(), token: TOKEN.into(), agent: "Mock".into(), preset: None });
    }
    let thread = state.new_start_thread("c", None);
    let link = state.connection("c").unwrap().link();
    // opened with no message, as the start page does
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, images: vec![], resume: None });
    thread
}

/// One test: the agents counted are those of the whole process, so two at once would count each other's.
#[test]
fn closing_an_empty_thread_ends_the_agent_on_the_proxy() {
    let addr = serve(mock_agent(), "");
    let backend = Backend::start(Arc::new(|| {}));
    let mut state = State::default();
    assert_eq!(agents_running(), 0);

    // a thread that is open: the agent runs, and goes when the window drops the thread
    let thread = thread_on(&backend, &mut state, addr);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !state.thread(&thread).unwrap().live {
        assert!(Instant::now() < deadline, "the thread never opened");
        if let Ok(Out::Event(e)) = backend.out.recv_timeout(Duration::from_millis(50)) {
            state.apply(e);
        }
    }
    wait_for("the agent to run", || agents_running() == 1);
    backend.send(Cmd::Close { thread });
    wait_for("the agent to be reclaimed", || agents_running() == 0);

    // a thread closed while it is still connecting leaves none behind either
    let thread = thread_on(&backend, &mut state, addr);
    backend.send(Cmd::Close { thread });
    std::thread::sleep(Duration::from_millis(1500));
    wait_for("no agent to be left", || agents_running() == 0);

    // and again, so that a leak that needs a second round shows
    let thread = thread_on(&backend, &mut state, addr);
    wait_for("the agent to run", || agents_running() == 1);
    backend.send(Cmd::Close { thread });
    wait_for("the agent to be reclaimed", || agents_running() == 0);

    what_the_agent_started_goes_with_it();
}

/// What an agent starts (a helper, a command) is in its process group and goes with it. Counted by the helper's
/// own command, `sleep 31337`, wherever it runs.
fn helpers_running() -> usize {
    let out = std::process::Command::new("ps").args(["-axo", "command="]).output().expect("run ps");
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.trim() == "sleep 31337").count()
}

fn what_the_agent_started_goes_with_it() {
    let addr = serve(mock_agent(), "--helper");
    let backend = Backend::start(Arc::new(|| {}));
    let mut state = State::default();
    let thread = thread_on(&backend, &mut state, addr);
    wait_for("the helper to run", || helpers_running() >= 1);
    let before = helpers_running();
    backend.send(Cmd::Close { thread });
    wait_for("the helper to be killed with its agent", || helpers_running() < before);
    wait_for("no helper to be left", || helpers_running() == 0);
}

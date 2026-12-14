//! The client backend against a real in-process proxy running the mock agent.

use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use v9_client::model::{Connection, Item, State};
use v9_client::runtime::{Backend, Cmd, Out};
use v9_core::link::ProxyLink;
use v9_proxy::config::parse_args;

const TOKEN: &str = "0123456789abcdef0123";
/// The mock agent belongs to v9-proxy, whose binaries cargo does not expose to this
/// package's tests, so build it on demand and find it in the target directory.
fn mock_agent() -> &'static str {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "-q", "--offline", "-p", "v9-proxy", "--bin", "v9-mock-agent"])
            .status()
            .expect("run cargo");
        assert!(status.success(), "building the mock agent failed");
        let target = std::env::var("CARGO_TARGET_DIR")
            .unwrap_or_else(|_| format!("{}/../../target", env!("CARGO_MANIFEST_DIR")));
        format!("{target}/debug/v9-mock-agent")
    })
}

fn serve() -> std::net::SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let args = ["--token", TOKEN, "--cwd", "/tmp", "--no-collab", "--agent", &format!("Mock={}", mock_agent())].map(String::from);
            let cfg = Arc::new(parse_args(args, &Default::default()).unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            v9_proxy::serve(listener, cfg, None).await;
        });
    });
    rx.recv().unwrap()
}

/// Applies backend output to `state` until `done` says to stop.
fn pump(backend: &Backend, state: &mut State, mut done: impl FnMut(&State) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done(state) {
        assert!(std::time::Instant::now() < deadline, "timed out; state: {state:#?}");
        if let Ok(Out::Event(e)) = backend.out.recv_timeout(Duration::from_millis(50)) {
            state.apply(e);
        }
    }
}

fn setup(addr: std::net::SocketAddr, token: &str) -> (Backend, State, String, ProxyLink) {
    let backend = Backend::start(Arc::new(|| {}));
    let mut state = State::default();
    state.connections.push(Connection { id: "c".into(), name: "mock".into(), address: addr.to_string(), token: token.into(), agent: "Mock".into() });
    let thread = state.new_thread("c", None);
    let link = state.connection("c").unwrap().link();
    (backend, state, thread, link)
}

#[test]
fn a_thread_streams_replies_tools_and_permissions() {
    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, TOKEN);

    state.push_user(&thread, "echo:hello from the client");
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hello from the client".into()) });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy && s.thread(&thread).unwrap().live);
    assert_eq!(state.thread(&thread).unwrap().items.last(), Some(&Item::Agent("hello from the client".into())));

    state.push_user(&thread, "tool");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "tool".into() });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    let items = &state.thread(&thread).unwrap().items;
    let tool = items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
    assert_eq!((tool.title.as_str(), tool.status.as_str(), tool.text.as_str()), ("Read Cargo.toml", "completed", "[workspace]"));

    state.push_user(&thread, "permission");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "permission".into() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().items.iter().any(|i| matches!(i, Item::Permission { .. })));
    let (req, title) = state.thread(&thread).unwrap().items.iter().find_map(|i| match i {
        Item::Permission { req, title, .. } => Some((req.clone(), title.clone())),
        _ => None,
    }).unwrap();
    assert_eq!(title, "Run rm -rf build");
    backend.send(Cmd::Answer { thread: thread.clone(), req, option: Some("allow".into()) });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    assert_eq!(state.thread(&thread).unwrap().items.last(), Some(&Item::Agent("selected allow".into())));
}

#[test]
fn a_bad_token_is_reported_on_the_thread() {
    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, "not-the-right-token-at-all");
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().connecting);
    let Some(Item::Notice(n)) = state.thread(&thread).unwrap().items.last() else { panic!() };
    assert!(n.contains("401"), "{n}");
}

#[test]
fn prompting_a_thread_that_is_not_open_says_so() {
    let (backend, mut state, thread, _) = setup("127.0.0.1:1".parse().unwrap(), TOKEN);
    state.push_user(&thread, "hi");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "hi".into() });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    assert_eq!(state.thread(&thread).unwrap().items.last(), Some(&Item::Notice("Not connected.".into())));
}

#[test]
fn probing_names_the_agent_and_reports_failures() {
    let addr = serve();
    let backend = Backend::start(Arc::new(|| {}));
    backend.send(Cmd::Probe { connection: "a".into(), link: ProxyLink::new(addr.to_string(), TOKEN).agent("Mock") });
    backend.send(Cmd::Probe { connection: "b".into(), link: ProxyLink::new(addr.to_string(), "wrong-wrong-wrong-wrong") });
    let mut results = std::collections::HashMap::new();
    while results.len() < 2 {
        if let Out::Probe { connection, result } = backend.out.recv_timeout(Duration::from_secs(10)).unwrap() {
            results.insert(connection, result);
        }
    }
    assert_eq!(results["a"], Ok("v9-mock-agent 0.1.0".to_string()));
    assert!(results["b"].as_ref().unwrap_err().contains("401"));
}

#[test]
fn changes_since_a_prompt_can_be_viewed_and_restored() {
    let dir = std::env::temp_dir().join(format!("v9-client-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git").current_dir(&dir).args(args)
            .env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t")
            .status().unwrap().success();
        assert!(ok);
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);

    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.push_user(&thread, "echo:go");
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: dir.to_str().unwrap().into(), prompt: Some("echo:go".into()) });
    pump(&backend, &mut state, |s| {
        let t = s.thread(&thread).unwrap();
        !t.busy && t.live && !t.checkpoints.is_empty()
    });
    let cp = state.thread(&thread).unwrap().checkpoints[0].clone();
    assert_eq!(cp.label, "Before: echo:go");

    // the "agent" edits files, then the user looks at the changes
    std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    backend.send(Cmd::Diff { thread: thread.clone(), from: Some(cp.id.clone()), to: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().diff.is_some());
    let diff = state.thread(&thread).unwrap().diff.clone().unwrap().unwrap();
    let mut paths: Vec<_> = diff.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["a.txt", "b.txt"]);
    let a = diff.patch.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(a.lines.iter().any(|(k, t)| *k == v9_client::diffview::Kind::Add && t == "two"));

    backend.send(Cmd::Restore { thread: thread.clone(), checkpoint: cp.id.clone() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().restore_note.is_some());
    assert!(state.thread(&thread).unwrap().restore_note.as_deref().unwrap().starts_with("Restored 1 file(s), removed 1"));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
    assert!(!dir.join("b.txt").exists());
    // the safety checkpoint taken before restoring shows up in the refreshed list
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().checkpoints.iter().any(|c| c.label == "Before restore"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_terminal_runs_on_the_proxy_and_renders_in_the_model() {
    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.push_user(&thread, "echo:hi");
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hi".into()) });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().live);

    backend.send(Cmd::TermOpen { thread: thread.clone(), cols: 80, rows: 24 });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminal.is_some());
    let id = state.thread(&thread).unwrap().terminal.as_ref().unwrap().id.clone();
    backend.send(Cmd::TermInput { thread: thread.clone(), id: id.clone(), data: b"echo sum-$((40+2))\n".to_vec() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminal.as_ref().unwrap().parser.lock().unwrap().screen().contents().contains("sum-42\n"));

    backend.send(Cmd::TermResize { thread: thread.clone(), id: id.clone(), cols: 60, rows: 12 });
    backend.send(Cmd::TermInput { thread: thread.clone(), id, data: b"exit 4\n".to_vec() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminal.as_ref().unwrap().exit == Some(4));
}

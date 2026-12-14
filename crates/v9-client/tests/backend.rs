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
    serve_with("")
}

/// `agent_args` are appended to the mock agent's command line.
fn serve_with(agent_args: &'static str) -> std::net::SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let args = ["--token", TOKEN, "--cwd", "/tmp", "--no-collab", "--agent", &format!("Mock={} {agent_args}", mock_agent())].map(String::from);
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hello from the client".into()), resume: None });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, resume: None });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: dir.to_str().unwrap().into(), prompt: Some("echo:go".into()), resume: None });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hi".into()), resume: None });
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

/// Runs one thread to its first reply and returns its state, so a second run can resume it.
fn first_run(addr: std::net::SocketAddr) -> (State, String, String) {
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.push_user(&thread, "echo:remember me");
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:remember me".into()), resume: None });
    pump(&backend, &mut state, |s| {
        let t = s.thread(&thread).unwrap();
        t.live && !t.busy
    });
    let session = state.thread(&thread).unwrap().session.clone().expect("the session id is kept");
    (state, thread, session)
}

fn second_run(addr: std::net::SocketAddr, state: &mut State, thread: &str, resume: Option<String>) -> Backend {
    // what a restart does: the thread is on disk, nothing is connected
    let t = state.thread_mut(thread).unwrap();
    t.live = false;
    t.busy = false;
    let link = state.connection("c").unwrap().link();
    let backend = Backend::start(Arc::new(|| {}));
    let _ = addr;
    state.push_user(thread, "echo:again");
    backend.send(Cmd::Open { thread: thread.into(), link, cwd: "/tmp".into(), prompt: Some("echo:again".into()), resume });
    pump(&backend, state, |s| {
        let t = s.thread(thread).unwrap();
        t.live && !t.busy
    });
    backend
}

fn texts(state: &State, thread: &str) -> Vec<String> {
    state.thread(thread).unwrap().items.iter().filter_map(|i| match i {
        Item::User(t) => Some(format!("you:{t}")),
        Item::Agent(t) => Some(format!("agent:{t}")),
        Item::Notice(t) => Some(format!("notice:{t}")),
        _ => None,
    }).collect()
}

#[test]
fn a_thread_resumes_its_session_after_a_restart() {
    let addr = serve();
    let (mut state, thread, session) = first_run(addr);
    assert!(session.starts_with("mock:"));
    second_run(addr, &mut state, &thread, Some(session.clone()));
    assert_eq!(state.thread(&thread).unwrap().session.as_deref(), Some(session.as_str()), "same session continues");
    let log = texts(&state, &thread);
    assert_eq!(log, ["you:echo:remember me", "agent:remember me", "you:echo:again", "agent:again"], "{log:?}");
}

#[test]
fn loading_an_old_session_does_not_duplicate_its_replayed_history() {
    let addr = serve_with("--load-only");
    let (mut state, thread, session) = first_run(addr);
    second_run(addr, &mut state, &thread, Some(session));
    let log = texts(&state, &thread);
    assert_eq!(log, ["you:echo:remember me", "agent:remember me", "you:echo:again", "agent:again"], "the replay is dropped: {log:?}");
}

#[test]
fn an_unknown_session_falls_back_to_a_new_one_with_a_notice() {
    let addr = serve();
    let (mut state, thread, _) = first_run(addr);
    second_run(addr, &mut state, &thread, Some("gone-for-good".into()));
    let log = texts(&state, &thread);
    assert!(log.iter().any(|l| l.starts_with("notice:The agent could not restore")), "{log:?}");
    assert_eq!(log.last().unwrap(), "agent:again");
    assert!(state.thread(&thread).unwrap().session.as_deref().unwrap().starts_with("mock:"), "the new session id replaces the old");
}

/// Opens a thread on a mock agent started with `args`, switches the mode and the model, and
/// asks the agent what it now believes.
fn switch_choices(args: &'static str, expect_config: bool) {
    use v9_core::acp::{ChoiceKind, Via};
    let addr = serve_with(args);
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().choices.mode.is_some());
    let choices = state.thread(&thread).unwrap().choices.clone();
    let (mode, model) = (choices.mode.unwrap(), choices.model.unwrap());
    assert_eq!((mode.current.as_str(), model.current.as_str()), ("ask", "mock-small"));
    assert_eq!(matches!(mode.via, Via::Config(_)), expect_config);
    assert_eq!(model.options.len(), 2);

    backend.send(Cmd::SetChoice { thread: thread.clone(), kind: ChoiceKind::Mode, via: mode.via, value: "plan".into() });
    backend.send(Cmd::SetChoice { thread: thread.clone(), kind: ChoiceKind::Model, via: model.via, value: "mock-large".into() });
    if expect_config {
        let effort = state.thread(&thread).unwrap().choices.effort.clone().expect("effort offered");
        assert_eq!(effort.current, "medium");
        backend.send(Cmd::SetChoice { thread: thread.clone(), kind: ChoiceKind::Effort, via: effort.via, value: "high".into() });
    }
    pump(&backend, &mut state, |s| {
        let c = &s.thread(&thread).unwrap().choices;
        c.mode.as_ref().is_some_and(|m| m.current == "plan") && c.model.as_ref().is_some_and(|m| m.current == "mock-large") && (!expect_config || c.effort.as_ref().is_some_and(|e| e.current == "high"))
    });
    state.push_user(&thread, "state?");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "state?".into() });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    assert_eq!(state.thread(&thread).unwrap().items.last(), Some(&Item::Agent(format!("mode=plan model=mock-large effort={}", if expect_config { "high" } else { "medium" }))));
}

#[test]
fn mode_and_model_can_be_switched_with_the_older_methods() {
    switch_choices("", false);
}

#[test]
fn mode_and_model_can_be_switched_with_config_options() {
    switch_choices("--config-options", true);
}

#[test]
fn an_agent_that_offers_no_choices_shows_none() {
    let addr = serve_with("--no-choices");
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:x".into()), resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().live && !s.thread(&thread).unwrap().busy && s.thread(&thread).unwrap().items.len() > 0);
    assert!(state.thread(&thread).unwrap().choices.is_empty());
}

#[test]
fn a_proxy_lists_folders_for_the_project_picker() {
    let addr = serve();
    let backend = Backend::start(Arc::new(|| {}));
    let root = std::env::temp_dir().join(format!("v9-browse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("b/deep")).unwrap();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("f.txt"), "x").unwrap();
    let link = ProxyLink::new(addr.to_string(), TOKEN).agent("Mock");
    let ask = |path: String| {
        backend.send(Cmd::Browse { browser: "t".into(), link: link.clone(), path, hidden: false });
        loop {
            if let Out::Dir { result, .. } = backend.out.recv_timeout(Duration::from_secs(10)).expect("a listing") {
                return result;
            }
        }
    };
    let top = ask(root.to_string_lossy().into()).unwrap();
    assert_eq!(top.dirs, vec!["a", "b"], "folders only, sorted");
    // the same connection answers the next request
    let deeper = ask(format!("{}/b", top.path)).unwrap();
    assert_eq!(deeper.dirs, vec!["deep"]);
    assert_eq!(deeper.parent.as_deref(), Some(top.path.as_str()));
    assert!(ask(format!("{}/missing", top.path)).is_err());
    assert!(!ask(String::new()).unwrap().home.is_empty(), "an empty path means home");
    backend.send(Cmd::BrowseClose { browser: "t".into() });
    let _ = std::fs::remove_dir_all(&root);
}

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
    state.connections.push(Connection { id: "c".into(), name: "mock".into(), address: addr.to_string(), token: token.into(), agent: "Mock".into(), preset: None });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hello from the client".into()), images: vec![], resume: None });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy && s.thread(&thread).unwrap().live);
    assert_eq!(state.thread(&thread).unwrap().items.last(), Some(&Item::Agent("hello from the client".into())));

    state.push_user(&thread, "tool");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "tool".into(), images: vec![] });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    let items = &state.thread(&thread).unwrap().items;
    let tool = items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
    assert_eq!((tool.title.as_str(), tool.status.as_str(), tool.text.as_str()), ("Read Cargo.toml", "completed", "[workspace]"));

    state.push_user(&thread, "permission");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "permission".into(), images: vec![] });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, images: vec![], resume: None });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().connecting);
    let n = &state.thread(&thread).unwrap().alerts.last().expect("an alert").text;
    assert!(n.contains("401"), "{n}");
}

#[test]
fn prompting_a_thread_that_is_not_open_says_so() {
    let (backend, mut state, thread, _) = setup("127.0.0.1:1".parse().unwrap(), TOKEN);
    state.push_user(&thread, "hi");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "hi".into(), images: vec![] });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    assert_eq!(state.thread(&thread).unwrap().alerts.last().map(|a| a.text.as_str()), Some("Not connected."));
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: dir.to_str().unwrap().into(), prompt: Some("echo:go".into()), images: vec![], resume: None });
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
fn a_terminal_runs_on_this_computer_and_renders_in_the_model() {
    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.push_user(&thread, "echo:hi");
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hi".into()), images: vec![], resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().live);

    backend.send(Cmd::TermOpen { thread: thread.clone(), cols: 80, rows: 24 });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminals.len() == 1);
    let id = state.thread(&thread).unwrap().terminals.first().unwrap().id.clone();
    backend.send(Cmd::TermInput { thread: thread.clone(), id: id.clone(), data: b"echo sum-$((40+2))\n".to_vec() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminals.first().unwrap().parser.lock().unwrap().screen().contents().contains("sum-42\n"));

    backend.send(Cmd::TermResize { thread: thread.clone(), id: id.clone(), cols: 60, rows: 12 });
    backend.send(Cmd::TermInput { thread: thread.clone(), id, data: b"exit 4\n".to_vec() });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().terminals.first().unwrap().exit == Some(4));
}

/// Runs one thread to its first reply and returns its state, so a second run can resume it.
fn first_run(addr: std::net::SocketAddr) -> (State, String, String) {
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.push_user(&thread, "echo:remember me");
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:remember me".into()), images: vec![], resume: None });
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
    backend.send(Cmd::Open { thread: thread.into(), link, cwd: "/tmp".into(), prompt: Some("echo:again".into()), images: vec![], resume });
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
fn an_unknown_session_falls_back_to_a_new_one_with_an_alert() {
    let addr = serve();
    let (mut state, thread, _) = first_run(addr);
    second_run(addr, &mut state, &thread, Some("gone-for-good".into()));
    let log = texts(&state, &thread);
    let t = state.thread(&thread).unwrap();
    assert!(t.alerts.iter().any(|a| a.text.starts_with("The agent could not restore")));
    assert!(!log.iter().any(|l| l.starts_with("notice:The agent could not restore")), "{log:?}");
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, images: vec![], resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().choices.mode.is_some());
    let choices = state.thread(&thread).unwrap().choices.clone();
    let (mode, model) = (choices.mode.unwrap(), choices.model.unwrap());
    assert_eq!((mode.current.as_str(), model.current.as_str()), ("ask", "mock-small"));
    assert_eq!(matches!(mode.via, Via::Config(_)), expect_config);
    assert_eq!(model.options.len(), 2);

    state.push_user(&thread, "state?");
    backend.send(Cmd::BotPrompt {
        thread: thread.clone(), text: "state?".into(), images: vec![], via: model.via.clone(),
        model: "mock-large".into(), previous: model.current.clone(),
    });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    let t = state.thread(&thread).unwrap();
    assert!(matches!(t.items.last(), Some(Item::Agent(text)) if text.contains("model=mock-large")));
    assert_eq!(t.choices.model.as_ref().unwrap().current, "mock-small");
    state.push_user(&thread, "state?");
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "state?".into(), images: vec![] });
    pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
    assert!(matches!(state.thread(&thread).unwrap().items.last(), Some(Item::Agent(text)) if text.contains("model=mock-small")));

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
    backend.send(Cmd::Prompt { thread: thread.clone(), text: "state?".into(), images: vec![] });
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
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:x".into()), images: vec![], resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().live && !s.thread(&thread).unwrap().busy && !s.thread(&thread).unwrap().items.is_empty());
    assert!(state.thread(&thread).unwrap().choices.is_empty());
}

/// Opens a thread whose project folder is `dir` and waits until the agent is idle.
fn open_in(dir: &std::path::Path) -> (Backend, State, String) {
    let addr = serve();
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: dir.to_str().unwrap().into(), prompt: None, images: vec![], resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().live);
    (backend, state, thread)
}

fn say(backend: &Backend, state: &mut State, thread: &str, text: &str) -> String {
    state.push_user(thread, text);
    backend.send(Cmd::Prompt { thread: thread.into(), text: text.into(), images: vec![] });
    pump(backend, state, |s| !s.thread(thread).unwrap().busy);
    match state.thread(thread).unwrap().items.last() {
        Some(Item::Agent(t)) => t.clone(),
        other => panic!("expected an agent reply, got {other:?}"),
    }
}

fn project_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("v9-client-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
}

#[test]
fn the_agent_reads_and_writes_the_project_through_the_client() {
    let dir = project_dir("fs");
    std::fs::write(dir.join("a.txt"), "hello from the client\n").unwrap();
    let outside = project_dir("fs-outside");
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    let (backend, mut state, thread) = open_in(&dir);

    assert_eq!(say(&backend, &mut state, &thread, &format!("fs:read:{}", dir.join("a.txt").display())), "read: hello from the client\n");
    assert_eq!(say(&backend, &mut state, &thread, &format!("fs:write:{}:written by the agent", dir.join("out/b.txt").display())), "written");
    assert_eq!(std::fs::read_to_string(dir.join("out/b.txt")).unwrap(), "written by the agent");

    // nothing outside the project folder is reachable
    let reply = say(&backend, &mut state, &thread, &format!("fs:read:{}", outside.join("secret.txt").display()));
    assert!(reply.starts_with("error:") && reply.contains("outside the project folder"), "{reply}");
    let target = outside.join("planted.txt");
    let reply = say(&backend, &mut state, &thread, &format!("fs:write:{}:x", target.display()));
    assert!(reply.contains("outside the project folder"), "{reply}");
    assert!(!target.exists());
}

#[test]
fn the_agent_runs_commands_on_this_computer_in_the_project() {
    let dir = project_dir("cmd");
    let (backend, mut state, thread) = open_in(&dir);
    let reply = say(&backend, &mut state, &thread, "term:pwd; echo done >&2; exit 5");
    assert!(reply.starts_with("exit=5 out="), "{reply}");
    assert!(reply.contains(dir.to_str().unwrap()) && reply.contains("done"), "{reply}");
}

#[test]
fn without_a_project_folder_the_agent_gets_no_access() {
    // "/" is no project: the client does not offer its files or commands at all
    let (backend, mut state, thread) = open_in(std::path::Path::new("/"));
    let reply = say(&backend, &mut state, &thread, "fs:read:/etc/hosts");
    assert!(reply.starts_with("error:"), "{reply}");
    let reply = say(&backend, &mut state, &thread, "term:echo hi");
    assert!(reply.starts_with("error:"), "{reply}");
}

#[test]
fn a_choice_reaches_the_waiting_agent_in_the_same_turn() {
    let dir = project_dir("live-choice");
    let (backend, mut state, thread) = open_in(&dir);
    let prompt = r#"mcpcall:ask_user:{"question":"Which?","options":["A","B"]}"#;
    for choice in [Some("B"), None] {
        state.push_user(&thread, prompt);
        backend.send(Cmd::Prompt { thread: thread.clone(), text: prompt.into(), images: vec![] });
        loop {
            match backend.out.recv_timeout(Duration::from_secs(10)).unwrap() {
                Out::Question { thread: target, question, options, reply } => {
                    assert_eq!(target, thread);
                    assert_eq!(question, "Which?");
                    assert_eq!(options, ["A", "B"]);
                    assert!(state.thread(&thread).unwrap().busy);
                    if let Some(text) = choice {
                        reply.send(text.into()).unwrap();
                    }
                    break;
                }
                Out::Event(event) => {
                    state.apply(event);
                    assert!(state.thread(&thread).unwrap().busy, "{:?}", state.thread(&thread).unwrap().items);
                }
                _ => {}
            }
        }
        pump(&backend, &mut state, |s| !s.thread(&thread).unwrap().busy);
        let items = &state.thread(&thread).unwrap().items;
        let Some(Item::Agent(text)) = items.last() else { panic!("{items:?}") };
        if choice.is_some() {
            assert_eq!(text, "B");
        } else {
            assert!(text.contains("dismissed"), "{text}");
        }
    }
}

#[test]
fn an_agent_on_the_proxy_reaches_the_project_on_this_computer_through_the_bridge() {
    let dir = project_dir("bridge");
    std::fs::write(dir.join("a.txt"), "alpha\nbeta\n").unwrap();
    let outside = project_dir("bridge-outside");
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    let (backend, mut state, thread) = open_in(&dir);

    // what the proxy told the agent: only the tools that do not touch its own disk, and where the project is
    let meta: serde_json::Value = serde_json::from_str(&say(&backend, &mut state, &thread, "meta?")).unwrap();
    let tools: Vec<&str> = meta["claudeCode"]["options"]["tools"].as_array().unwrap().iter().filter_map(|t| t.as_str()).collect();
    for banned in ["Bash", "Read", "Write", "Edit", "MultiEdit", "Glob", "Grep", "NotebookEdit"] {
        assert!(!tools.contains(&banned), "{banned} must stay off: {tools:?}");
    }
    assert!(tools.contains(&"WebFetch"));
    assert!(meta["systemPrompt"]["append"].as_str().unwrap().contains(dir.to_str().unwrap()));
    // and the client can list what was attached
    let plugins: Vec<String> = state.thread(&thread).unwrap().plugins.iter().map(|(n, _)| n.clone()).collect();
    assert!(plugins.contains(&"v9-workspace".to_string()), "{plugins:?}");

    // relative paths mean the project folder on this computer
    assert_eq!(say(&backend, &mut state, &thread, r#"mcpcall:read_file:{"path":"a.txt"}"#), "alpha\nbeta\n");
    assert_eq!(say(&backend, &mut state, &thread, r#"mcpcall:read_file:{"path":"a.txt","line":2,"limit":1}"#), "beta\n");
    assert!(say(&backend, &mut state, &thread, r#"mcpcall:write_file:{"path":"src/new.txt","content":"made remotely"}"#).starts_with("wrote 13 bytes"));
    assert_eq!(std::fs::read_to_string(dir.join("src/new.txt")).unwrap(), "made remotely");
    assert!(say(&backend, &mut state, &thread, r#"mcpcall:edit_file:{"path":"a.txt","old_string":"beta","new_string":"gamma"}"#).starts_with("edited a.txt (1 replacement)"));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "alpha\ngamma\n");
    let dup = say(&backend, &mut state, &thread, r#"mcpcall:edit_file:{"path":"a.txt","old_string":"a","new_string":"x"}"#);
    assert!(dup.starts_with("error:") && dup.contains("occurs"), "{dup}");

    let out = say(&backend, &mut state, &thread, r#"mcpcall:run_command:{"command":"pwd; cat a.txt; exit 3"}"#);
    assert!(out.starts_with("exit code 3\n") && out.contains(dir.to_str().unwrap()) && out.contains("gamma"), "{out}");
    let slow = say(&backend, &mut state, &thread, r#"mcpcall:run_command:{"command":"echo started; sleep 30","timeout_secs":1}"#);
    assert!(slow.starts_with("timed out after 1s") && slow.contains("started"), "{slow}");

    // nothing outside the project folder, whatever the agent asks for
    let r = say(&backend, &mut state, &thread, &format!(r#"mcpcall:read_file:{{"path":"{}"}}"#, outside.join("secret.txt").display()));
    assert!(r.starts_with("error:") && r.contains("outside the project folder"), "{r}");
    let r = say(&backend, &mut state, &thread, r#"mcpcall:read_file:{"path":"../x"}"#);
    assert!(r.starts_with("error:"), "{r}");
    let r = say(&backend, &mut state, &thread, r#"mcpcall:run_command:{"command":"pwd","cwd":"/"}"#);
    assert!(r.starts_with("error:") && r.contains("outside the project folder"), "{r}");
}

#[test]
fn a_thread_knows_whether_its_agent_takes_images() {
    for (args, expect) in [("", true), ("--no-images", false)] {
        let addr = serve_with(args);
        let (backend, mut state, thread, link) = setup(addr, TOKEN);
        assert_eq!(state.thread(&thread).unwrap().takes_images, None, "unknown before it connects");
        state.thread_mut(&thread).unwrap().connecting = true;
        backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: None, images: vec![], resume: None });
        pump(&backend, &mut state, |s| s.thread(&thread).unwrap().takes_images.is_some());
        assert_eq!(state.thread(&thread).unwrap().takes_images, Some(expect), "args {args:?}");
    }
}

#[test]
fn the_context_usage_an_agent_reports_is_kept() {
    let addr = serve_with("");
    let (backend, mut state, thread, link) = setup(addr, TOKEN);
    assert_eq!(state.thread(&thread).unwrap().usage, None);
    state.thread_mut(&thread).unwrap().connecting = true;
    backend.send(Cmd::Open { thread: thread.clone(), link, cwd: "/tmp".into(), prompt: Some("echo:hi".into()), images: vec![], resume: None });
    pump(&backend, &mut state, |s| s.thread(&thread).unwrap().usage.is_some());
    assert_eq!(state.thread(&thread).unwrap().usage, Some((53000, 200000)));
}

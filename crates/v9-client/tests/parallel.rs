//! Several agents working at once against one in-process proxy: how many events arrive, how
//! many times the window would be asked to repaint, and how long the agents take to start.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use v9_client::model::{Connection, Event, State};
use v9_client::runtime::{Backend, Cmd, Out};
use v9_proxy::config::parse_args;

const TOKEN: &str = "0123456789abcdef0123";
const AGENTS: usize = 8;
const CHUNKS: usize = 100;
const GAP_MS: u64 = 20;

fn mock_agent() -> String {
    let status = std::process::Command::new(env!("CARGO")).args(["build", "-q", "--offline", "-p", "v9-proxy", "--bin", "v9-mock-agent"]).status().expect("run cargo");
    assert!(status.success(), "building the mock agent failed");
    let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{}/../../target", env!("CARGO_MANIFEST_DIR")));
    format!("{target}/debug/v9-mock-agent")
}

fn serve(cwd: &str) -> std::net::SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    let (agent, cwd) = (mock_agent(), cwd.to_string());
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let args = ["--token", TOKEN, "--cwd", &cwd, "--no-collab", "--agent", &format!("Mock={agent}")].map(String::from);
            let cfg = Arc::new(parse_args(args, &Default::default()).unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            v9_proxy::serve(listener, cfg, None).await;
        });
    });
    rx.recv().unwrap()
}

/// A git project with some files in it, so that a checkpoint has something to scan.
fn project() -> String {
    let dir = std::env::temp_dir().join(format!("v9-parallel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in 0..20 {
        std::fs::create_dir_all(dir.join(format!("d{d}"))).unwrap();
        for f in 0..50 {
            std::fs::write(dir.join(format!("d{d}/f{f}.txt")), format!("file {d} {f}\n").repeat(40)).unwrap();
        }
    }
    let git = |args: &[&str]| assert!(std::process::Command::new("git").current_dir(&dir).args(args).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
    dir.to_string_lossy().into_owned()
}

#[test]
fn eight_agents_streaming_at_once_do_not_flood_the_window() {
    let cwd = project();
    let addr = serve(&cwd);
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let backend = Backend::start(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    let mut state = State::default();
    state.connections.push(Connection { id: "c".into(), name: "mock".into(), address: addr.to_string(), token: TOKEN.into(), agent: "Mock".into(), preset: None });
    let threads: Vec<String> = (0..AGENTS).map(|_| state.new_thread("c", None)).collect();
    // the first thread is the one on screen
    backend.set_focus(Some(&threads[0]));

    let started = Instant::now();
    for t in &threads {
        let link = state.connection("c").unwrap().link();
        let prompt = format!("stream:{CHUNKS}:{GAP_MS}");
        backend.send(Cmd::Open { thread: t.clone(), link, cwd: cwd.clone(), prompt: Some(prompt), images: vec![], resume: None });
    }

    let (mut events, mut words, mut done) = (0, 0, 0);
    let mut first_word: Vec<Option<Duration>> = vec![None; AGENTS];
    let deadline = Instant::now() + Duration::from_secs(60);
    while done < AGENTS {
        assert!(Instant::now() < deadline, "timed out: {done}/{AGENTS} done, {events} events");
        let Ok(Out::Event(e)) = backend.out.recv_timeout(Duration::from_millis(50)) else { continue };
        events += 1;
        match &e {
            Event::Update { thread, .. } => {
                words += 1;
                let i = threads.iter().position(|t| t == thread).unwrap();
                first_word[i].get_or_insert(started.elapsed());
            }
            Event::Done { .. } => done += 1,
            _ => {}
        }
        state.apply(e);
    }
    let total = started.elapsed();
    std::thread::sleep(Duration::from_millis(100));
    let repaints = repaints.load(Ordering::SeqCst);
    let slowest_start = first_word.iter().flatten().max().unwrap();
    println!(
        "{AGENTS} agents x {CHUNKS} chunks: {events} events ({words} words), {repaints} repaints (was {events}), \
         all done in {total:.2?}, slowest agent started streaming after {slowest_start:.2?}"
    );
    assert_eq!(words, AGENTS * CHUNKS, "no word is lost");
    assert!(repaints * 4 < events, "{repaints} repaints for {events} events");
    for t in &threads {
        let text: String = state.thread(t).unwrap().items.iter().filter_map(|i| if let v9_client::model::Item::Agent(a) = i { Some(a.as_str()) } else { None }).collect();
        assert!(text.starts_with("word0 ") && text.contains(&format!("word{} ", CHUNKS - 1)), "thread {t} lost words");
    }
}

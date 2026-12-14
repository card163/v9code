use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::net::TcpListener;
use v9_core::acp::{self, Update};
use v9_core::client::{AcpClient, Incoming};
use v9_core::link::ProxyLink;
use v9_core::transport::connect_ws;
use v9_proxy::collab::Collab;
use v9_proxy::config::parse_args;

const TOKEN: &str = "0123456789abcdef0123";
const MOCK: &str = env!("CARGO_BIN_EXE_v9-mock-agent");

struct Proxy {
    addr: SocketAddr,
    collab: Option<Arc<Collab>>,
}

async fn start(extra: &[&str]) -> Proxy {
    let mut args: Vec<String> = ["--token", TOKEN, "--cwd", "/tmp"].map(String::from).into();
    args.extend(extra.iter().map(|s| s.to_string()));
    let cfg = Arc::new(parse_args(args, &Default::default()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let collab = if cfg.collab { Some(Collab::start(cfg.clone()).await.unwrap()) } else { None };
    tokio::spawn(v9_proxy::serve(listener, cfg, collab.clone()));
    Proxy { addr, collab }
}

fn mock_agent() -> String {
    format!("Mock={MOCK}")
}

struct Chat {
    client: AcpClient,
    incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    session: String,
    /// `_v9/checkpoint_created` notifications seen while chatting.
    created: Vec<Value>,
}

async fn open(link: ProxyLink) -> Result<Chat, String> {
    let (client, incoming) = AcpClient::new(connect_ws(&link).await?);
    client.request("initialize", acp::initialize_params("test", "0")).await.map_err(|e| e.to_string())?;
    let s = client.request("session/new", acp::new_session_params("/tmp", vec![])).await.map_err(|e| e.to_string())?;
    Ok(Chat { client, incoming, session: s["sessionId"].as_str().unwrap().into(), created: vec![] })
}

fn text_of(params: &Value) -> Option<String> {
    match acp::parse_update(params) {
        Some((_, Update::AgentText(t))) => Some(t),
        _ => None,
    }
}

impl Chat {
    /// Sends a prompt and returns the agent text; `permission` is the option id to answer with.
    async fn say(&mut self, text: &str, permission: Option<&str>) -> String {
        let client = self.client.clone();
        let params = acp::prompt_params(&self.session, text);
        let mut done = tokio::spawn(async move { client.request("session/prompt", params).await });
        let mut out = String::new();
        loop {
            tokio::select! {
                r = &mut done => { r.unwrap().unwrap(); break; }
                Some(ev) = self.incoming.recv() => match ev {
                    Incoming::Notification { method, params } => {
                        if method == "_v9/checkpoint_created" { self.created.push(params.clone()); }
                        out.extend(text_of(&params))
                    }
                    Incoming::Request { id, params, .. } => {
                        let req = acp::parse_permission(&params).unwrap();
                        let pick = permission.unwrap_or("deny");
                        let opt = req.options.iter().find(|o| o.id == pick).unwrap();
                        self.client.respond(id, Ok(acp::permission_selected(&opt.id)));
                    }
                    Incoming::Closed => break,
                },
            }
        }
        while let Ok(Incoming::Notification { method, params }) = self.incoming.try_recv() {
            if method == "_v9/checkpoint_created" { self.created.push(params.clone()); }
            out.extend(text_of(&params));
        }
        out
    }
}

#[tokio::test]
async fn streams_a_reply_through_the_proxy() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let mut chat = open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    assert_eq!(chat.say("echo:hello world", None).await, "hello world");
    assert_eq!(chat.say("plain", None).await, "mock: plain");
}

#[tokio::test]
async fn refuses_bad_tokens_and_unknown_agents() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let bad = open(ProxyLink::new(p.addr.to_string(), "wrong-token-wrong-token")).await.err().unwrap();
    assert!(bad.contains("401"), "{bad}");
    let missing = open(ProxyLink::new(p.addr.to_string(), TOKEN).agent("Nope")).await.err().unwrap();
    assert!(missing.contains("404"), "{missing}");
    assert!(open(ProxyLink::new(p.addr.to_string(), TOKEN).agent("mock")).await.is_ok(), "names ignore case");
}

#[tokio::test]
async fn relays_permission_requests_to_the_client() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let mut chat = open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    assert_eq!(chat.say("permission", Some("allow")).await, "selected allow");
    assert_eq!(chat.say("permission", Some("deny")).await, "selected deny");
}

#[tokio::test]
async fn rewrites_a_missing_cwd() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let (client, _rx) = AcpClient::new(connect_ws(&ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap());
    client.request("initialize", acp::initialize_params("t", "0")).await.unwrap();
    let s = client.request("session/new", acp::new_session_params("/definitely/not/here", vec![])).await.unwrap();
    assert_eq!(s["sessionId"], "mock:/tmp");
}

#[tokio::test]
async fn agents_are_handed_the_collaboration_server() {
    let p = start(&["--agent", &mock_agent()]).await;
    let mut chat = open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    let servers: Value = serde_json::from_str(&chat.say("mcp?", None).await).unwrap();
    let entry = &servers[0];
    assert_eq!(entry["name"], "v9-collab");
    assert_eq!(entry["type"], "http");
    assert!(entry["url"].as_str().unwrap().starts_with("http://127.0.0.1:"));
    assert!(entry["headers"].to_string().contains("x-v9-depth"));
}

#[tokio::test]
async fn no_collab_flag_hides_the_server() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let mut chat = open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    assert_eq!(chat.say("mcp?", None).await, "[]");
}

#[tokio::test]
async fn an_agent_can_delegate_to_another_agent() {
    let p = start(&["--agent", &mock_agent(), "--agent", &format!("Second={MOCK}")]).await;
    let c = p.collab.clone().unwrap();
    let call = |name: &str, args: Value| json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});

    let listed = c.dispatch(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), 1).await.unwrap();
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 2);

    let names = c.dispatch(&call("v9_list_agents", json!({})), 1).await.unwrap();
    assert_eq!(names["result"]["content"][0]["text"], "Mock (local)\nSecond (local)");

    let answer = c.dispatch(&call("v9_ask_agent", json!({"agent": "second", "prompt": "echo:delegated"})), 1).await.unwrap();
    assert_eq!(answer["result"]["content"][0]["text"], "delegated");
    assert!(answer["result"]["isError"].is_null());

    let unknown = c.dispatch(&call("v9_ask_agent", json!({"agent": "ghost", "prompt": "x"})), 1).await.unwrap();
    assert_eq!(unknown["result"]["isError"], true);

    let deep = c.dispatch(&call("v9_ask_agent", json!({"agent": "Mock", "prompt": "x"})), 3).await.unwrap();
    assert_eq!(deep["result"]["isError"], true);
}

#[tokio::test]
async fn delegation_works_over_http_with_the_secret() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let p = start(&["--agent", &mock_agent()]).await;
    let c = p.collab.clone().unwrap();
    let body = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"v9_ask_agent","arguments":{"agent":"Mock","prompt":"echo:over http"}}}).to_string();
    let request = |secret: &str| {
        format!("POST /mcp HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {secret}\r\nx-v9-depth: 1\r\nContent-Length: {}\r\n\r\n{body}", body.len())
    };
    let send = |raw: String| {
        let addr = c.addr();
        async move {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            s.write_all(raw.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        }
    };
    assert!(send(request("wrong")).await.starts_with("HTTP/1.1 401"));
    let ok = send(request(c.secret())).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(ok.contains("over http"), "{ok}");
}

#[tokio::test]
async fn proxies_chain_and_delegation_depth_grows() {
    let far = start(&["--agent", &mock_agent()]).await;
    let near_agent = format!("Far=ws://{}/?token={TOKEN}&agent=Mock", far.addr);
    let near = start(&["--agent", &near_agent]).await;

    let mut chat = open(ProxyLink::new(near.addr.to_string(), TOKEN).agent("Far")).await.unwrap();
    assert_eq!(chat.say("echo:through two proxies", None).await, "through two proxies");

    // the far proxy saw a chained connection (depth 1), so its collaboration entry is depth 2
    let servers: Value = serde_json::from_str(&chat.say("mcp?", None).await).unwrap();
    let depth = servers[0]["headers"].as_array().unwrap().iter().find(|h| h["name"] == "x-v9-depth").unwrap()["value"].clone();
    assert_eq!(depth, "2");
}

// ---------------------------------------------------------------- checkpoints

fn git_repo() -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("v9-e2e-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let run = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .current_dir(&dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t")
            .status().unwrap().success();
        assert!(ok, "git {args:?}");
    };
    run(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    run(&["add", "-A"]);
    run(&["commit", "-q", "-m", "init"]);
    dir
}

async fn open_in(p: &Proxy, cwd: &str) -> Chat {
    let (client, incoming) = AcpClient::new(connect_ws(&ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap());
    client.request("initialize", acp::initialize_params("test", "0")).await.unwrap();
    let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.unwrap();
    Chat { client, incoming, session: s["sessionId"].as_str().unwrap().into(), created: vec![] }
}

#[tokio::test]
async fn every_prompt_is_checkpointed_and_changes_can_be_diffed_and_restored() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let repo = git_repo();
    let mut chat = open_in(&p, repo.to_str().unwrap()).await;
    let ask = |chat: &Chat, method: &str, extra: Value| {
        let mut params = json!({"sessionId": chat.session});
        params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let client = chat.client.clone();
        let method = method.to_string();
        async move { client.request(&method, params).await }
    };

    // the first prompt makes a checkpoint of the clean tree and announces it
    assert_eq!(chat.say("echo:first", None).await, "first");
    assert_eq!(chat.created.len(), 1);
    assert_eq!(chat.created[0]["checkpoint"]["label"], "Before: echo:first");

    // the agent "edits" the tree; the next prompt's checkpoint captures it
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("new.txt"), "n\n").unwrap();
    chat.say("echo:second", None).await;

    let list = ask(&chat, "_v9/checkpoints", json!({})).await.unwrap();
    let cps = list["checkpoints"].as_array().unwrap();
    assert_eq!(cps.len(), 2);
    assert_eq!(cps[1]["label"], "Before: echo:second");
    let (first, second) = (cps[0]["id"].as_str().unwrap().to_string(), cps[1]["id"].as_str().unwrap().to_string());

    let d = ask(&chat, "_v9/diff", json!({"from": first, "to": second})).await.unwrap();
    let mut paths: Vec<&str> = d["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    paths.sort();
    assert_eq!(paths, ["a.txt", "new.txt"]);
    assert!(d["patch"].as_str().unwrap().contains("+two"));

    let r = ask(&chat, "_v9/restore", json!({"checkpoint": first})).await.unwrap();
    assert_eq!((r["restored"].as_u64(), r["removed"].as_u64()), (Some(1), Some(1)));
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");
    assert!(!repo.join("new.txt").exists());

    let err = ask(&chat, "_v9/diff", json!({"from": "zzz"})).await.unwrap_err();
    assert!(err.message.contains("bad checkpoint id"), "{err}");
    let _ = std::fs::remove_dir_all(repo);
}

#[tokio::test]
async fn checkpoints_can_be_turned_off_and_non_repos_are_tolerated() {
    let p = start(&["--agent", &mock_agent(), "--no-collab", "--no-checkpoints"]).await;
    let repo = git_repo();
    let mut chat = open_in(&p, repo.to_str().unwrap()).await;
    chat.say("echo:x", None).await;
    let list = chat.client.request("_v9/checkpoints", json!({"sessionId": chat.session})).await.unwrap();
    assert!(list["checkpoints"].as_array().unwrap().is_empty());

    let q = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let mut plain = open_in(&q, "/tmp").await;
    assert_eq!(plain.say("echo:still works", None).await, "still works");
    let err = plain.client.request("_v9/checkpoints", json!({"sessionId": plain.session})).await.unwrap_err();
    assert!(err.message.contains("not a git repository"), "{err}");
    let unknown = plain.client.request("_v9/checkpoints", json!({"sessionId": "nope"})).await.unwrap_err();
    assert!(unknown.message.contains("unknown session"));
    let _ = std::fs::remove_dir_all(repo);
}

#[tokio::test]
async fn a_chained_proxy_leaves_the_extensions_to_the_far_proxy() {
    let far = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let near = start(&["--agent", &format!("Far=ws://{}/?token={TOKEN}&agent=Mock", far.addr), "--no-collab"]).await;
    let repo = git_repo();
    let (client, mut rx) = AcpClient::new(connect_ws(&ProxyLink::new(near.addr.to_string(), TOKEN).agent("Far")).await.unwrap());
    client.request("initialize", acp::initialize_params("t", "0")).await.unwrap();
    let s = client.request("session/new", acp::new_session_params(repo.to_str().unwrap(), vec![])).await.unwrap();
    let session = s["sessionId"].as_str().unwrap();
    let c = client.request("_v9/checkpoint/create", json!({"sessionId": session, "label": "via chain"})).await.unwrap();
    assert_eq!(c["checkpoint"]["label"], "via chain");
    drop(rx.try_recv());
    let _ = std::fs::remove_dir_all(repo);
}

// ---------------------------------------------------------------- terminals

fn b64(s: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(s)
}

async fn terminal_output(chat: &mut Chat, want: &str) -> (String, Option<i64>) {
    use base64::Engine as _;
    let mut text = String::new();
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while tokio::time::Instant::now() < end {
        let Ok(Some(Incoming::Notification { method, params })) = tokio::time::timeout(std::time::Duration::from_millis(200), chat.incoming.recv()).await else { continue };
        match method.as_str() {
            "_v9/terminal/output" => text.push_str(&String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(params["data"].as_str().unwrap()).unwrap())),
            "_v9/terminal/exit" => return (text, params["code"].as_i64()),
            _ => {}
        }
        if (want == "*" && !text.is_empty()) || (want != "*" && !want.is_empty() && text.contains(want)) {
            break;
        }
    }
    (text, None)
}

#[tokio::test]
async fn a_client_can_open_and_drive_a_terminal() {
    let p = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let dir = std::env::temp_dir().canonicalize().unwrap();
    let mut chat = open_in(&p, dir.to_str().unwrap()).await;
    let r = chat.client.request("_v9/terminal/open", json!({"sessionId": chat.session, "cols": 90, "rows": 20})).await.unwrap();
    let tid = r["terminalId"].as_str().unwrap().to_string();
    // a shell may discard what is typed before it has started: wait for its first output
    let _ = terminal_output(&mut chat, "*").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    chat.client.notify("_v9/terminal/input", json!({"terminalId": tid, "data": b64("echo hi-$((20+1)); pwd\n")}));
    let (text, _) = terminal_output(&mut chat, dir.to_str().unwrap()).await;
    assert!(text.contains("hi-21") && text.contains(dir.to_str().unwrap()), "{text}");
    // it keeps working next to the agent
    assert_eq!(chat.say("echo:agent too", None).await, "agent too");
    chat.client.notify("_v9/terminal/input", json!({"terminalId": tid, "data": b64("exit 5\n")}));
    let (_, code) = terminal_output(&mut chat, "").await;
    assert_eq!(code, Some(5));
}

#[tokio::test]
async fn terminals_can_be_refused_and_need_a_known_session() {
    let p = start(&["--agent", &mock_agent(), "--no-collab", "--no-terminal"]).await;
    let chat = open_in(&p, "/tmp").await;
    let err = chat.client.request("_v9/terminal/open", json!({"sessionId": chat.session})).await.unwrap_err();
    assert!(err.message.contains("disabled"), "{err}");
    let q = start(&["--agent", &mock_agent(), "--no-collab"]).await;
    let chat = open_in(&q, "/tmp").await;
    let err = chat.client.request("_v9/terminal/open", json!({"sessionId": "nope"})).await.unwrap_err();
    assert!(err.message.contains("unknown session"), "{err}");
}

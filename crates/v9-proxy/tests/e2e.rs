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
}

async fn open(link: ProxyLink) -> Result<Chat, String> {
    let (client, incoming) = AcpClient::new(connect_ws(&link).await?);
    client.request("initialize", acp::initialize_params("test", "0")).await.map_err(|e| e.to_string())?;
    let s = client.request("session/new", acp::new_session_params("/tmp", vec![])).await.map_err(|e| e.to_string())?;
    Ok(Chat { client, incoming, session: s["sessionId"].as_str().unwrap().into() })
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
                        let _ = method;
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
            let _ = method;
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
async fn the_memory_history_is_one_answer_that_needs_the_token_and_no_agent() {
    // the agent would fail to start: only a stats connection can succeed
    let p = start(&["--agent", "Gone=/nonexistent/agent", "--no-collab"]).await;
    let v = v9_core::transport::fetch_stats(&ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    assert_eq!(v["intervalSecs"], 300);
    let samples = v["samples"].as_array().unwrap();
    // where there is /proc the answer ends with a reading from now
    if std::path::Path::new("/proc/self/status").exists() {
        let last = samples.last().unwrap().as_array().unwrap();
        assert_eq!(last.len(), 5);
        assert!(last[1].as_u64().unwrap() > 0);
    }
    let bad = v9_core::transport::fetch_stats(&ProxyLink::new(p.addr.to_string(), "wrong-token-wrong-token")).await.unwrap_err();
    assert!(bad.contains("401"), "{bad}");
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

#[tokio::test]
async fn a_client_without_a_workspace_gets_no_workspace_tools() {
    // `open` advertises no file or terminal access; the agent must still not get this machine's shell or disk
    let p = start(&["--agent", &mock_agent()]).await;
    let mut chat = open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap();
    let meta: Value = serde_json::from_str(&chat.say("meta?", None).await).unwrap();
    assert!(meta["claudeCode"]["options"]["disallowedTools"].as_array().unwrap().contains(&json!("Bash")));
    let servers: Value = serde_json::from_str(&chat.say("mcp?", None).await).unwrap();
    assert!(servers.as_array().unwrap().iter().all(|s| s["name"] != "v9-workspace"));
}

#[tokio::test]
async fn reconnects_mid_turn_without_restarting_or_losing_output() {
    use tokio::net::TcpStream;
    use tokio::time::{timeout, Duration};
    timeout(Duration::from_secs(12), async {
        let p = start(&["--agent", &mock_agent(), "--no-collab", "--max-conn", "1"]).await;
        let gate = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let link = ProxyLink::new(gate.local_addr().unwrap().to_string(), TOKEN);
        let (cut, disconnect) = tokio::sync::oneshot::channel();
        let forwarder = tokio::spawn(async move {
            let (mut front, _) = gate.accept().await.unwrap();
            let mut back = TcpStream::connect(p.addr).await.unwrap();
            tokio::select! {
                _ = disconnect => {},
                _ = tokio::io::copy_bidirectional(&mut front, &mut back) => panic!("unexpected EOF"),
            }
            drop((front,back));
            // The original agent completes its prompt with no client attached.
            tokio::time::sleep(Duration::from_millis(700)).await;
            let (mut front, _) = gate.accept().await.unwrap();
            let mut back = TcpStream::connect(p.addr).await.unwrap();
            let _ = tokio::io::copy_bidirectional(&mut front, &mut back).await;
        });
        let (client, mut incoming) = AcpClient::new(v9_core::recovery::connect(&link).await.unwrap());
        client.request("initialize", acp::initialize_params("test","0")).await.unwrap();
        let s = client.request("session/new", acp::new_session_params("/tmp", vec![])).await.unwrap();
        let session = s["sessionId"].as_str().unwrap().to_owned();
        let params = acp::prompt_params(&session, "stream:5:80");
        let runner = client.clone();
        let done = tokio::spawn(async move { runner.request("session/prompt", params).await });
        let mut out = String::new();
        let mut cut = Some(cut);
        while !out.contains("word4") {
            match incoming.recv().await.unwrap() {
                Incoming::Notification {params,..} => if let Some(text) = text_of(&params) {
                    out.push_str(&text);
                    if let Some(cut) = cut.take() { cut.send(()).unwrap(); }
                },
                _ => panic!("lost the active session"),
            }
        }
        done.await.unwrap().unwrap();
        assert_eq!(out, "word0 word1 word2 word3 word4 ");
        let mut chat = Chat {client,incoming,session};
        assert_eq!(chat.say("echo:still here",None).await,"still here");
        forwarder.abort();
    }).await.unwrap();
}

async fn idle_chat(flags: &str, seconds: &str) -> Chat {
    let agent = format!("{} {flags}", mock_agent());
    let p = start(&["--agent", &agent, "--no-collab", "--idle-timeout", seconds]).await;
    open(ProxyLink::new(p.addr.to_string(), TOKEN)).await.unwrap()
}

#[tokio::test]
async fn idle_agent_is_reaped_and_restores_session_and_settings() {
    let mut chat = idle_chat("", "1").await;
    let first = chat.say("process?", None).await;
    let pid = first.split(':').next().unwrap().parse::<i32>().unwrap();
    chat.client.request("session/set_model", json!({"sessionId":chat.session,"modelId":"large"})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    #[cfg(unix)]
    // SAFETY: signal zero checks existence without delivering a signal.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    let after = chat.say("process?", None).await;
    assert!(!after.starts_with(&format!("{pid}:")));
    assert!(after.ends_with(&format!(":true:large:{}", chat.session)), "{after}");
}

#[tokio::test]
async fn idle_load_does_not_duplicate_history() {
    let mut chat = idle_chat("--load-only", "1").await;
    chat.say("echo:first", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let after = chat.say("process?", None).await;
    assert!(after.contains(":true:") && !after.contains("old answer"), "{after}");
}

#[tokio::test]
async fn failed_restore_never_starts_a_blank_session() {
    let mut chat = idle_chat("--reject-restore", "1").await;
    chat.say("echo:first", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    for _ in 0..2 {
        let err = chat.client.request("session/prompt", acp::prompt_params(&chat.session, "echo:private")).await.unwrap_err();
        assert!(err.to_string().contains("Request not sent"));
    }
}

#[tokio::test]
async fn unsupported_or_disabled_idle_keeps_process() {
    let mut unsupported = idle_chat("--no-restore", "1").await;
    let mut disabled = idle_chat("", "0").await;
    let a = unsupported.say("process?", None).await;
    let b = disabled.say("process?", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(unsupported.say("process?", None).await, a);
    assert_eq!(disabled.say("process?", None).await, b);
}

#[tokio::test]
async fn outstanding_prompt_survives_silence_longer_than_idle_timeout() {
    let mut chat = idle_chat("", "1").await;
    let first = chat.say("process?", None).await;
    assert_eq!(chat.say("stream:1:1500", None).await, "word0 ");
    assert_eq!(chat.say("process?", None).await, first);
}

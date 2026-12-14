//! One WebSocket connection = one agent session. Lines are relayed untouched except for
//! the two adjustments in [`rewrite_client_line`].

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::Message;
use v9_core::net::{query_param, same_token};
use v9_core::transport::{connect_ws, spawn_stdio, Lines, Spawn};

use crate::collab::Collab;
use crate::config::{Agent, Config, Kind};
use crate::ext;
use crate::log;

/// A chain longer than this is a loop, not a plan.
const MAX_CHAIN: u32 = 4;

/// Accepts connections until the listener is dropped or ctrl-c is pressed.
pub async fn serve(listener: TcpListener, cfg: Arc<Config>, collab: Option<Arc<Collab>>) {
    let slots = Arc::new(Semaphore::new(cfg.max_conn));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue };
                let (cfg, collab, slots) = (cfg.clone(), collab.clone(), slots.clone());
                tokio::spawn(async move { session(stream, peer, cfg, collab, slots).await });
            }
        }
    }
}

fn refuse(status: u16, why: &str) -> ErrorResponse {
    http::Response::builder().status(status).body(Some(why.to_string())).unwrap()
}

struct Admitted {
    agent: Agent,
    depth: u32,
}

fn admit(req: &Request, cfg: &Config, peer: SocketAddr) -> Result<Admitted, ErrorResponse> {
    if !cfg.allow.is_empty() && !peer.ip().to_canonical().is_loopback() && !cfg.allow.iter().any(|c| c.contains(peer.ip())) {
        return Err(refuse(403, "source not allowed"));
    }
    let query = req.uri().query().unwrap_or("");
    let bearer = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(String::from);
    let given = query_param(query, "token").or(bearer).unwrap_or_default();
    if !same_token(&given, &cfg.token) {
        return Err(refuse(401, "bad token"));
    }
    let depth: u32 = query_param(query, "depth").and_then(|d| d.parse().ok()).unwrap_or(0);
    if depth > MAX_CHAIN {
        return Err(refuse(508, "proxy chain too long"));
    }
    let name = query_param(query, "agent");
    let agent = cfg.find_agent(name.as_deref()).ok_or_else(|| refuse(404, "unknown agent"))?.clone();
    Ok(Admitted { agent, depth })
}

async fn session(stream: TcpStream, peer: SocketAddr, cfg: Arc<Config>, collab: Option<Arc<Collab>>, slots: Arc<Semaphore>) {
    let admitted: Arc<Mutex<Option<Admitted>>> = Default::default();
    let slot = slots.try_acquire_owned();
    let has_slot = slot.is_ok();
    let cell = admitted.clone();
    let callback_cfg = cfg.clone();
    let ws = tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, resp: Response| {
        let a = admit(req, &callback_cfg, peer)?;
        if !has_slot {
            return Err(refuse(503, "too many sessions"));
        }
        *cell.lock().unwrap() = Some(a);
        Ok(resp)
    })
    .await;
    let Ok(ws) = ws else { return };
    let Some(Admitted { agent, depth }) = admitted.lock().unwrap().take() else { return };
    let _slot = slot;
    log!("{peer}: session started (agent {}, depth {depth})", agent.name);
    match open_agent(&cfg, &agent, depth).await {
        Ok((lines, _child)) => {
            // a chained proxy owns the real working directory, so it answers the extensions
            let local = matches!(agent.kind, Kind::Local { .. });
            relay(ws, lines, &cfg, collab.as_deref(), depth, local).await
        }
        Err(e) => log!("{peer}: {e}"),
    }
    log!("{peer}: session ended");
}

/// Starts or connects to the agent. The returned child (local agents) is killed when
/// dropped, so the caller holds it for the lifetime of the session.
pub async fn open_agent(cfg: &Config, agent: &Agent, depth: u32) -> Result<(Lines, Option<tokio::process::Child>), String> {
    match &agent.kind {
        Kind::Local { program, args } => {
            let env = [("V9_DEPTH".to_string(), depth.to_string())].into_iter().collect();
            let cwd = cfg.agent_cwd();
            let (lines, child) = spawn_stdio(Spawn { program, args, cwd: Some(&cwd), env: &env })?;
            Ok((lines, Some(child)))
        }
        Kind::Upstream(link) => Ok((connect_ws(&link.clone().depth(depth + 1)).await?, None)),
    }
}

#[derive(Default)]
pub struct Negotiated {
    initialize_id: Option<String>,
    agent_takes_http_mcp: bool,
    /// `session/new` request id -> the directory it asked for.
    new_sessions: std::collections::HashMap<String, String>,
    /// Session id -> working directory.
    cwds: std::collections::HashMap<String, String>,
}

async fn relay<S>(ws: tokio_tungstenite::WebSocketStream<S>, mut agent: Lines, cfg: &Config, collab: Option<&Collab>, depth: u32, local: bool)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = ws.split();
    let state = Mutex::new(Negotiated::default());
    let offer = collab.filter(|_| cfg.collab && depth < cfg.max_depth);
    let to_agent = agent.tx.clone();
    // lines the proxy itself sends to the client (extension replies, notifications)
    let (own_tx, mut own_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let terminals = crate::terminal::Terminals::new(own_tx.clone(), None);
    let from_client = async {
        while let Some(Ok(msg)) = stream.next().await {
            match msg {
                Message::Text(t) => {
                    let text = t.as_str();
                    if local {
                        if let Some(reply) = intercept(text, cfg, &state, &own_tx, &terminals).await {
                            if !reply.is_empty() {
                                let _ = own_tx.send(reply);
                            }
                            continue;
                        }
                    }
                    let line = rewrite_client_line(text, cfg, offer, depth, &state);
                    if to_agent.send(line).is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    };
    let from_agent = async {
        loop {
            let line = tokio::select! {
                l = agent.rx.recv() => match l { Some(l) => l, None => break },
                Some(l) = own_rx.recv() => l,
            };
            note_agent_line(&line, &state);
            if sink.send(Message::text(line)).await.is_err() {
                break;
            }
        }
    };
    tokio::select! { _ = from_client => {}, _ = from_agent => {} }
    let _ = sink.close().await;
}

fn cwd_of(state: &Mutex<Negotiated>, params: &Value) -> Option<String> {
    let session = params["sessionId"].as_str()?;
    state.lock().unwrap().cwds.get(session).cloned()
}

/// Answers `_v9/*` requests and checkpoints before each prompt. Returns the reply line when
/// the message was fully handled here; `None` means "forward it to the agent".
async fn intercept(line: &str, cfg: &Config, state: &Mutex<Negotiated>, own: &tokio::sync::mpsc::UnboundedSender<String>, terminals: &crate::terminal::Terminals) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    let method = v["method"].as_str()?;
    if method.starts_with("_v9/terminal/") {
        let id = v.get("id").cloned();
        let result = if cfg.terminals {
            let cwd = cwd_of(state, &v["params"]);
            terminals.handle(method, &v["params"], cwd.as_deref(), id.is_some())
        } else {
            Some(Err(v9_core::rpc::RpcError::new(-32601, "terminals are disabled on this proxy")))
        };
        // notifications get no reply
        return match (id, result) {
            (Some(id), Some(result)) => Some(v9_core::rpc::Msg::Response { id, result }.to_line()),
            _ => Some(String::new()),
        };
    }
    if ext::is_ext(method) {
        let id = v.get("id").cloned()?;
        let cwd = cwd_of(state, &v["params"]);
        let result = ext::handle(method, &v["params"], cwd.as_deref()).await;
        return Some(v9_core::rpc::Msg::Response { id, result }.to_line());
    }
    if method == "session/prompt" && cfg.checkpoints {
        if let Some(cwd) = cwd_of(state, &v["params"]) {
            let session = v["params"]["sessionId"].as_str().unwrap_or("");
            let text = v["params"]["prompt"][0]["text"].as_str().unwrap_or("");
            // not a git repository, or git missing: the prompt still goes through
            if let Ok(cp) = crate::git::create(std::path::Path::new(&cwd), session, &format!("Before: {text}")).await {
                let note = v9_core::rpc::Msg::Notification { method: ext::CHECKPOINT_CREATED.into(), params: json!({"sessionId": session, "checkpoint": cp}) };
                let _ = own.send(note.to_line());
            }
        }
    }
    None
}

fn note_agent_line(line: &str, state: &Mutex<Negotiated>) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let mut st = state.lock().unwrap();
    let id = v["id"].to_string();
    if st.initialize_id.as_deref() == Some(id.as_str()) {
        st.agent_takes_http_mcp = v["result"]["agentCapabilities"]["mcpCapabilities"]["http"] == json!(true);
    }
    if let Some(cwd) = st.new_sessions.remove(&id) {
        if let Some(session) = v["result"]["sessionId"].as_str() {
            st.cwds.insert(session.to_string(), cwd);
        }
    }
}

/// Two adjustments to what a client sends:
/// 1. `cwd` of `session/new|load|resume|fork` falls back to the proxy's directory when it
///    does not exist here, since the client's paths belong to another machine.
/// 2. When collaboration is on and the agent takes HTTP MCP, the v9 collaboration server
///    is added to the session's MCP servers.
pub fn rewrite_client_line(line: &str, cfg: &Config, collab: Option<&Collab>, depth: u32, state: &Mutex<Negotiated>) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let method = v["method"].as_str().unwrap_or("").to_string();
    let request_id = v["id"].to_string();
    match method.as_str() {
        "initialize" => {
            state.lock().unwrap().initialize_id = Some(v["id"].to_string());
            return line.to_string();
        }
        "session/new" | "session/load" | "session/resume" | "session/fork" => {}
        _ => return line.to_string(),
    }
    let Some(params) = v.get_mut("params").and_then(Value::as_object_mut) else { return line.to_string() };
    if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
        if !std::path::Path::new(cwd).is_dir() {
            params.insert("cwd".into(), json!(cfg.agent_cwd()));
        }
    }
    if let Some(cwd) = params.get("cwd").and_then(Value::as_str).map(String::from) {
        let mut st = state.lock().unwrap();
        match params.get("sessionId").and_then(Value::as_str) {
            Some(session) => {
                st.cwds.insert(session.to_string(), cwd);
            }
            None => {
                st.new_sessions.insert(request_id, cwd);
            }
        }
    }
    if let Some(c) = collab {
        if state.lock().unwrap().agent_takes_http_mcp && method != "session/fork" {
            let servers = params.entry("mcpServers").or_insert_with(|| json!([]));
            if let Some(list) = servers.as_array_mut() {
                list.retain(|s| s["name"] != json!("v9-collab"));
                list.push(c.mcp_entry(depth + 1));
            }
        }
    }
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        crate::config::parse_args(
            ["--token", "0123456789abcdef", "--agent", "A=a", "--cwd", "/"].map(String::from),
            &Default::default(),
        )
        .unwrap()
    }

    #[test]
    fn missing_directories_fall_back_to_the_proxy_cwd() {
        let st = Mutex::new(Negotiated::default());
        let out = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/no/such/dir","mcpServers":[]}}"#, &cfg(), None, 0, &st);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["params"]["cwd"], "/");
        let kept = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#, &cfg(), None, 0, &st);
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap()["params"]["cwd"], "/tmp");
    }

    #[test]
    fn other_lines_pass_through_untouched() {
        let st = Mutex::new(Negotiated::default());
        let line = r#"{"jsonrpc":"2.0",  "id":2,"method":"session/prompt","params":{"x":1}}"#;
        assert_eq!(rewrite_client_line(line, &cfg(), None, 0, &st), line);
        assert_eq!(rewrite_client_line("not json", &cfg(), None, 0, &st), "not json");
    }
}

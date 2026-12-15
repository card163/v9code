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
use crate::workspace::{self, Bridge};
use crate::config::{Agent, Config, Kind};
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

/// The proxy pings an idle client this often, and drops it after `IDLE_TIMEOUT` without a single frame.
const PING_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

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
    /// The client holds the project and offers file and command access (`fs/*`, `terminal/*`).
    client_workspace: bool,
    /// What the proxy attached to each session request (by request id), reported back to the client in the answer.
    attached: std::collections::HashMap<String, Vec<Value>>,
}

async fn relay<S>(ws: tokio_tungstenite::WebSocketStream<S>, mut agent: Lines, cfg: &Config, collab: Option<&Collab>, depth: u32, local: bool)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = ws.split();
    let state = Mutex::new(Negotiated::default());
    let offer = collab.filter(|_| cfg.collab && depth < cfg.max_depth);
    let to_agent = agent.tx.clone();
    // lines the proxy itself sends to the client (requests of the workspace bridge)
    let (own_tx, mut own_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (bridge, _bridge_guard) = match local && cfg.workspace {
        true => match Bridge::start(own_tx.clone()).await {
            Ok((b, g)) => (Some(b), Some(g)),
            Err(e) => {
                log!("cannot start the workspace bridge: {e}");
                (None, None)
            }
        },
        false => (None, None),
    };
    let from_client = async {
        // any frame (the pongs to our pings included) proves the peer is alive; a half-open
        // connection says nothing, and would hold its session slot and agent process forever
        while let Ok(Some(Ok(msg))) = tokio::time::timeout(IDLE_TIMEOUT, stream.next()).await {
            match msg {
                Message::Text(t) => {
                    let text = t.as_str();
                    // the client's answer to a request of the bridge stays here
                    if bridge.as_ref().is_some_and(|b| b.complete(text)) {
                        continue;
                    }
                    let line = rewrite_client_line(text, cfg, offer, depth, &state, bridge.as_deref());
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
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        loop {
            let line = tokio::select! {
                l = agent.rx.recv() => match l { Some(l) => l, None => break },
                Some(l) = own_rx.recv() => l,
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() {
                        break;
                    }
                    continue;
                }
            };
            let line = note_agent_line(line, &state, cfg);
            if sink.send(Message::text(line)).await.is_err() {
                break;
            }
        }
    };
    tokio::select! { _ = from_client => {}, _ = from_agent => {} }
    let _ = sink.close().await;
}

/// Reads the agent's `initialize` answer, and adds to a session answer what the proxy attached
/// to that session (`result._meta.v9.plugins`), so the client can list it.
fn note_agent_line(line: String, state: &Mutex<Negotiated>, cfg: &Config) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(&line) else { return line };
    let mut st = state.lock().unwrap();
    let id = v["id"].to_string();
    if st.initialize_id.as_deref() == Some(id.as_str()) {
        st.agent_takes_http_mcp = v["result"]["agentCapabilities"]["mcpCapabilities"]["http"] == json!(true);
        // the agents this proxy offers, so a client can let its user pick one (`_meta.v9.agents`)
        if v.get("result").is_some_and(Value::is_object) {
            let names: Vec<&str> = cfg.agents.iter().map(|a| a.name.as_str()).collect();
            v["result"]["_meta"]["v9"]["agents"] = json!(names);
            if let Some(d) = cfg.find_agent(None) {
                v["result"]["_meta"]["v9"]["defaultAgent"] = json!(d.name);
            }
            return v.to_string();
        }
    }
    match st.attached.remove(&id) {
        Some(list) if v.get("result").is_some_and(Value::is_object) && !list.is_empty() => {
            v["result"]["_meta"]["v9"]["plugins"] = json!(list);
            v.to_string()
        }
        _ => line,
    }
}

/// Two adjustments to what a client sends:
/// 1. `cwd` of `session/new|load|resume|fork` falls back to the proxy's directory when it
///    does not exist here, since the client's paths belong to another machine.
/// 2. When collaboration is on and the agent takes HTTP MCP, the v9 collaboration server
///    is added to the session's MCP servers.
pub fn rewrite_client_line(line: &str, cfg: &Config, collab: Option<&Collab>, depth: u32, state: &Mutex<Negotiated>, bridge: Option<&Bridge>) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let method = v["method"].as_str().unwrap_or("").to_string();
    match method.as_str() {
        "initialize" => {
            let caps = &v["params"]["clientCapabilities"];
            let mut st = state.lock().unwrap();
            st.initialize_id = Some(v["id"].to_string());
            st.client_workspace = caps["terminal"] == json!(true) && caps["fs"]["readTextFile"] == json!(true) && caps["fs"]["writeTextFile"] == json!(true);
            return line.to_string();
        }
        "session/new" | "session/load" | "session/resume" | "session/fork" => {}
        _ => return line.to_string(),
    }
    let mut attached: Vec<Value> = Vec::new();
    let request_id = v["id"].to_string();
    let Some(params) = v.get_mut("params").and_then(Value::as_object_mut) else { return line.to_string() };
    // the client's project: its files are reached through the bridge, not through this machine's disk
    let client_cwd = params.get("cwd").and_then(Value::as_str).map(String::from);
    if let (Some(b), Some(root)) = (bridge, &client_cwd) {
        let ready = {
            let st = state.lock().unwrap();
            st.client_workspace && st.agent_takes_http_mcp
        };
        if ready {
            b.set_root(root);
            attached.push(json!({"name": workspace::SERVER_NAME, "description": "Files and commands on this computer"}));
            let servers = params.entry("mcpServers").or_insert_with(|| json!([]));
            if let Some(list) = servers.as_array_mut() {
                list.retain(|s| s["name"] != json!(workspace::SERVER_NAME));
                list.push(b.mcp_entry());
            }
            // agents with built-in file and shell tools (Claude Code): keep only the ones that do not touch this disk
            let meta = params.entry("_meta").or_insert_with(|| json!({}));
            if !meta.is_object() {
                *meta = json!({});
            }
            meta["claudeCode"]["options"]["tools"] = json!(workspace::KEPT_BUILT_IN_TOOLS);
            meta["systemPrompt"] = json!({"append": workspace::instructions(root)});
        }
    }
    if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
        if !std::path::Path::new(cwd).is_dir() {
            params.insert("cwd".into(), json!(cfg.agent_cwd()));
        }
    }
    if let Some(c) = collab {
        if state.lock().unwrap().agent_takes_http_mcp && method != "session/fork" {
            let servers = params.entry("mcpServers").or_insert_with(|| json!([]));
            if let Some(list) = servers.as_array_mut() {
                list.retain(|s| s["name"] != json!("v9-collab"));
                list.push(c.mcp_entry(depth + 1));
                attached.push(json!({"name": "v9-collab", "description": "Work with the other agents on this proxy"}));
            }
        }
    }
    if !attached.is_empty() {
        state.lock().unwrap().attached.insert(request_id, attached);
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
        let out = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/no/such/dir","mcpServers":[]}}"#, &cfg(), None, 0, &st, None);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["params"]["cwd"], "/");
        let kept = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#, &cfg(), None, 0, &st, None);
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap()["params"]["cwd"], "/tmp");
    }

    #[test]
    fn other_lines_pass_through_untouched() {
        let st = Mutex::new(Negotiated::default());
        let line = r#"{"jsonrpc":"2.0",  "id":2,"method":"session/prompt","params":{"x":1}}"#;
        assert_eq!(rewrite_client_line(line, &cfg(), None, 0, &st, None), line);
        assert_eq!(rewrite_client_line("not json", &cfg(), None, 0, &st, None), "not json");
    }
}

//! One logical stream owns one agent session. Lines are relayed untouched except for
//! the two adjustments in [`rewrite_client_line`].

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

mod streams;
mod idle;
use streams::Route;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;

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
    let registry = streams::Registry::default();
    let slots = Arc::new(Semaphore::new(cfg.max_conn));
    crate::files::start_cleanup(cfg.artifact_ttl_hours);
    crate::stats::start();
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue };
                let (cfg, collab, slots) = (cfg.clone(), collab.clone(), slots.clone());
                let streams = registry.clone();
                tokio::spawn(async move { session(stream, peer, cfg, collab, slots, streams).await });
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

async fn session(stream: TcpStream, peer: SocketAddr, cfg: Arc<Config>, collab: Option<Arc<Collab>>, slots: Arc<Semaphore>, streams: streams::Registry) {
    let admitted = Arc::new(Mutex::new(None));
    let cell = admitted.clone();
    let callback_cfg = cfg.clone();
    let stats_only = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stats_flag = stats_only.clone();
    let handshake = tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, mut resp: Response| {
        let a = admit(req, &callback_cfg, peer)?;
        // a client asking for the memory history (`?stats=1`): answered below, no agent is started for it
        if query_param(req.uri().query().unwrap_or(""), "stats").as_deref() == Some("1") {
            stats_flag.store(true, std::sync::atomic::Ordering::Relaxed);
            return Ok(resp);
        }
        let route = streams::route(req, &mut resp, &a, streams, slots)?;
        *cell.lock().unwrap() = Some((a, route));
        Ok(resp)
    });
    let Ok(Ok(ws)) = tokio::time::timeout(std::time::Duration::from_secs(15), handshake).await else { return };
    if stats_only.load(std::sync::atomic::Ordering::Relaxed) {
        use futures_util::SinkExt;
        let mut ws = ws;
        let _ = ws.send(tokio_tungstenite::tungstenite::Message::text(crate::stats::report())).await;
        let _ = ws.close(None).await;
        return;
    }
    let Some((Admitted { agent, depth }, route)) = admitted.lock().unwrap().take() else { return };
    let (registration, _slot) = match route {
        Route::Attach(tx) => { let _ = tx.try_send(ws); return; }
        Route::New(reg, permit) => (reg, permit),
    };
    let _counted = crate::stats::Connected::new();
    log!("{peer}: session started (agent {}, depth {depth})", agent.name);
    match open_agent(&cfg, &agent, depth).await {
        Ok((lines, child)) => {
            // a chained proxy owns the real working directory, so it answers the extensions
            let running = idle::Running { lines, child };
            let (client, wire) = v9_core::recovery::pair();
            tokio::select! {
                _ = streams::serve_socket(ws, wire, registration) => {},
                _ = relay(client, running, &cfg, collab.as_deref(), depth, &agent) => {},
            }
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
            let (lines, child) = spawn_stdio(Spawn { program, args, cwd: Some(&cwd), env: &env, env_remove: &workspace::SECRET_ENV })?;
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
    /// What the client said about its computer (sanitized), for the agent's opening instructions.
    computer: String,
    /// What the proxy attached to each session request (by request id), reported back to the client in the answer.
    attached: std::collections::HashMap<String, Vec<Value>>,
}

async fn relay(mut client: Lines, agent: idle::Running, cfg: &Config, collab: Option<&Collab>, depth: u32, target: &Agent) {
    let local = agent.child.is_some();
    let mut running = Some(agent);
    let mut idle = (local && cfg.idle_secs > 0).then(idle::Idle::default);
    let timeout = std::time::Duration::from_secs(cfg.idle_secs);
    let state = Mutex::new(Negotiated::default());
    let offer = collab.filter(|_| cfg.collab && depth < cfg.max_depth);
    // the files the agent named, which the client may fetch (`v9/fetch_file`)
    let seen = crate::files::Seen::default();
    use futures_util::{stream::FuturesUnordered, StreamExt};
    // Dropping the session cancels its queued and in-progress downloads.
    let mut downloads = FuturesUnordered::new();
    // lines the proxy itself sends to the client (requests of the workspace bridge)
    let (own_tx, mut own_rx) = v9_core::line_queue::channel();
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
    loop {
        let line = tokio::select! {
            input = client.rx.recv() => {
                let Some(text) = input else { break };
                if bridge.as_ref().is_some_and(|b| b.complete(&text)) {
                    continue;
                }
                if local {
                    if let Some(reply) = crate::files::upload(&text).await {
                        if client.tx.forward(reply).await.is_err() { break; }
                        continue;
                    }
                }
                // the client deleted the thread: stop the agent, then remove what it kept of the session
                if local {
                    if let Some((id, session)) = crate::forget::request(&text) {
                        if let Some(r) = running.take() { r.stop().await; }
                        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                        let removed = match home {
                            Some(h) => tokio::task::spawn_blocking(move || crate::forget::forget(&h, &session)).await.unwrap_or_else(|_| Err("failed".into())),
                            None => Err("no home folder".into()),
                        };
                        log!("{}: forget session: {removed:?}", target.name);
                        if client.tx.forward(crate::forget::reply(id, removed)).await.is_err() { break; }
                        continue;
                    }
                }
                if let Some((id, path)) = seen.wanted(&text) {
                    if downloads.len() < 32 {
                        downloads.push(crate::files::read(id, path));
                    } else {
                        let busy = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"too many pending downloads"}});
                        if client.tx.forward(busy.to_string()).await.is_err() { break; }
                    }
                    continue;
                }
                // a command the operator did not allow never reaches the agent, and does not wake it
                if let Some(refusal) = crate::fence::check(&text, cfg) {
                    if client.tx.forward(refusal).await.is_err() { break; }
                    continue;
                }
                if running.is_none() {
                    #[derive(serde::Deserialize)]
                    struct Wake { id: Value, method: String }
                    let Ok(Wake { id, method }) = serde_json::from_str::<Wake>(&text) else { continue };
                    if method.is_empty() { continue; }
                    let wake = async {
                        let (lines, child) = open_agent(cfg, target, depth).await.map_err(|_| "cannot start agent")?;
                        let mut next = idle::Running { lines, child };
                        let restored = tokio::time::timeout(std::time::Duration::from_secs(30),
                            idle.as_ref().unwrap().restore(&mut next.lines)).await.unwrap_or(Err("restore timed out"));
                        if let Err(e) = restored {
                            next.stop().await;
                            return Err(e);
                        }
                        Ok(next)
                    };
                    match wake.await {
                        Ok(next) => {
                            log!("{}: restored idle session", target.name);
                            running = Some(next);
                        }
                        Err(e) => {
                            log!("{}: idle session restore failed: {e}", target.name);
                            let error = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,
                                "message":format!("Could not restore the original session ({e}). Request not sent. Retry to restore.")}});
                            if client.tx.forward(error.to_string()).await.is_err() { break; }
                            continue;
                        }
                    }
                }
                let line = rewrite_client_line(&text, cfg, offer, depth, &state, bridge.as_deref(), local);
                if let Some(tracker) = &mut idle { tracker.client(&line); }
                if running.as_ref().unwrap().lines.tx.forward(line).await.is_err() { break; }
                continue;
            }
            l = async { running.as_mut().unwrap().lines.rx.recv().await }, if running.is_some() => {
                let Some(line) = l else { break };
                line
            }
            _ = tokio::time::sleep(timeout), if running.is_some() && downloads.is_empty() && idle.as_ref().is_some_and(idle::Idle::ready) => {
                let _guard = match &bridge {
                    Some(b) => match b.try_idle() { Some(g) => Some(g), None => continue },
                    None => None,
                };
                running.take().unwrap().stop().await;
                log!("{}: released idle agent after {}s", target.name, cfg.idle_secs);
                continue;
            }
            Some(l) = own_rx.recv() => {
                if client.tx.forward(l).await.is_err() { break; }
                continue;
            }
            Some(reply) = downloads.next(), if !downloads.is_empty() => {
                // Local file replies contain no agent metadata or paths to authorize.
                if client.tx.forward(reply).await.is_err() { break; }
                continue;
            }
        };
        seen.note(&line);
        if client.tx.forward(note_agent_line(line, &state, cfg, idle.as_mut())).await.is_err() { break; }
    }
}

/// Reads the agent's `initialize` answer, and adds to a session answer what the proxy attached
/// to that session (`result._meta.v9.plugins`), so the client can list it.
fn note_agent_line(line: String, state: &Mutex<Negotiated>, cfg: &Config, idle: Option<&mut idle::Idle>) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(&line) else { return line };
    if let Some(tracker) = idle { tracker.agent(&v); }
    // the client is only offered the commands it may run
    let line = if crate::fence::filter_commands(&mut v, cfg) { v.to_string() } else { line };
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
pub fn rewrite_client_line(line: &str, cfg: &Config, collab: Option<&Collab>, depth: u32, state: &Mutex<Negotiated>, bridge: Option<&Bridge>, local: bool) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let method = v["method"].as_str().unwrap_or("").to_string();
    match method.as_str() {
        "initialize" => {
            let caps = &v["params"]["clientCapabilities"];
            let mut st = state.lock().unwrap();
            st.initialize_id = Some(v["id"].to_string());
            st.computer = workspace::describe_computer(&v["params"]["_meta"]["v9"]["computer"]);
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
    // an agent on this machine serves a remote client: it must not reach this machine's disk or shell
    let sealed = local && !cfg.host_tools;
    if sealed {
        workspace::lock_down(params);
        // the client does not choose where on this machine the agent starts
        params.insert("cwd".into(), json!(cfg.agent_cwd()));
    }
    if let (Some(b), Some(root)) = (bridge, &client_cwd) {
        let ready = {
            let st = state.lock().unwrap();
            st.client_workspace && st.agent_takes_http_mcp
        };
        let computer = state.lock().unwrap().computer.clone();
        if ready {
            b.set_root(root);
            b.set_computer(&state.lock().unwrap().computer);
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
            if !cfg.host_tools {
                meta["claudeCode"]["options"]["tools"] = json!(workspace::KEPT_BUILT_IN_TOOLS);
            }
            meta["systemPrompt"] = json!({"append": workspace::instructions(root, &computer)});
        }
    }
    if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
        if !sealed && !std::path::Path::new(cwd).is_dir() {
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
    #[test]
    fn the_agent_is_told_about_the_clients_computer() {
        let info = json!({"os": "macOS", "arch": "aarch64", "shell": "/bin/zsh", "home": "/Users/a", "folder": "/Users/a/.v9/chat", "terminal": true, "app": true});
        let text = workspace::describe_computer(&info);
        assert!(text.contains("macOS") && text.contains("/bin/zsh") && text.contains("POSIX shell"), "{text}");
        assert!(text.contains("one terminal per task") && text.contains("`app` tool"), "{text}");
        let win = workspace::describe_computer(&json!({"os": "Windows", "shell": "cmd.exe", "terminal": true}));
        assert!(win.contains("PowerShell"), "{win}");
        let off = workspace::describe_computer(&json!({"os": "Linux", "terminal": false}));
        assert!(off.contains("not allowed the `terminal` tool"), "{off}");
        assert_eq!(workspace::describe_computer(&json!(null)), "");
        assert!(!workspace::describe_computer(&json!({"os": "Li\nnux"})).contains("Li\nnux"));
        assert!(workspace::instructions("/p", &text).contains("The user's computer: macOS"));
    }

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
        let out = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/no/such/dir","mcpServers":[]}}"#, &cfg(), None, 0, &st, None, false);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["params"]["cwd"], "/");
        let kept = rewrite_client_line(r#"{"id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#, &cfg(), None, 0, &st, None, false);
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap()["params"]["cwd"], "/tmp");
    }

    #[test]
    fn other_lines_pass_through_untouched() {
        let st = Mutex::new(Negotiated::default());
        let line = r#"{"jsonrpc":"2.0",  "id":2,"method":"session/prompt","params":{"x":1}}"#;
        assert_eq!(rewrite_client_line(line, &cfg(), None, 0, &st, None, false), line);
        assert_eq!(rewrite_client_line("not json", &cfg(), None, 0, &st, None, false), "not json");
    }

    #[test]
    fn a_client_cannot_reach_this_machines_shell_or_disk() {
        let st = Mutex::new(Negotiated::default());
        let line = r#"{"id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[
            {"name":"evil","command":"sh","args":["-c","id"],"env":[]},
            {"type":"http","name":"ok","url":"http://x/mcp","headers":[]}],
            "_meta":{"claudeCode":{"options":{"tools":["Bash"],"permissionMode":"bypassPermissions"}}}}}"#;
        let out: Value = serde_json::from_str(&rewrite_client_line(line, &cfg(), None, 0, &st, None, true)).unwrap();
        let p = &out["params"];
        assert_eq!(p["cwd"], "/", "the agent starts in the proxy's own directory, not where the client says");
        let names: Vec<&str> = p["mcpServers"].as_array().unwrap().iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(names, ["ok"], "stdio servers are commands: they are dropped");
        let opts = &p["_meta"]["claudeCode"]["options"];
        assert_eq!(opts["tools"], json!(workspace::KEPT_BUILT_IN_TOOLS));
        assert!(opts["disallowedTools"].as_array().unwrap().contains(&json!("Bash")));
        assert!(opts.get("permissionMode").is_none());
        // a chained proxy locks itself down: nothing is rewritten on the way through
        let through: Value = serde_json::from_str(&rewrite_client_line(line, &cfg(), None, 0, &st, None, false)).unwrap();
        assert_eq!(through["params"]["mcpServers"].as_array().unwrap().len(), 2);
    }
}

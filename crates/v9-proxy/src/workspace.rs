//! The client's computer is the workspace. An agent that runs here, on the proxy's machine,
//! reaches the project folder on the client through a small MCP server the proxy starts for
//! each connection (HTTP, loopback only, per-connection secret). Its tools forward to the
//! client over the same WebSocket, using ACP's own client methods (`fs/read_text_file`,
//! `fs/write_text_file`, `terminal/*`), and the client keeps them inside the project folder.
//!
//! Agents with built-in file and shell tools (Claude Code) would otherwise use the proxy's own
//! disk, so the proxy also turns those off for the session and tells the agent where the project is.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use v9_core::net::{random_token, same_token};
use v9_core::rpc::RpcError;

use crate::collab::reply;

pub const SERVER_NAME: &str = "v9-workspace";
/// Ids of the requests the proxy itself sends to the client.
const ID_PREFIX: &str = "v9w-";
const MAX_BODY: usize = 8 << 20;
/// A command that runs longer than this is killed and its output so far is returned.
const COMMAND_LIMIT: Duration = Duration::from_secs(120);

type Pending = Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>;

pub struct Bridge {
    addr: SocketAddr,
    secret: String,
    /// Lines for the client; the relay writes them to the WebSocket.
    to_client: mpsc::UnboundedSender<String>,
    pending: Pending,
    next: AtomicU64,
    /// The project folder on the client, against which relative paths are resolved.
    root: Mutex<String>,
}

impl Bridge {
    /// Binds a loopback port and serves until the returned guard is dropped.
    pub async fn start(to_client: mpsc::UnboundedSender<String>) -> std::io::Result<(Arc<Bridge>, Guard)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let bridge = Arc::new(Bridge {
            addr: listener.local_addr()?,
            secret: random_token(),
            to_client,
            pending: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            root: Mutex::new(String::new()),
        });
        let server = bridge.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move {
                    let _ = server.handle(stream).await;
                });
            }
        });
        Ok((bridge, Guard(task)))
    }

    pub fn set_root(&self, root: &str) {
        *self.root.lock().unwrap() = root.to_string();
    }

    pub fn root(&self) -> String {
        self.root.lock().unwrap().clone()
    }

    pub fn mcp_entry(&self) -> Value {
        json!({
            "type": "http",
            "name": SERVER_NAME,
            "url": format!("http://{}/mcp", self.addr),
            "headers": [{"name": "Authorization", "value": format!("Bearer {}", self.secret)}],
        })
    }

    /// If `line` is the client's answer to one of our requests, delivers it and returns true.
    pub fn complete(&self, line: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return false };
        let Some(id) = v["id"].as_str().filter(|id| id.starts_with(ID_PREFIX) && v.get("method").is_none()) else { return false };
        if let Some(tx) = self.pending.lock().unwrap().remove(id) {
            let _ = tx.send(match v.get("error") {
                Some(e) => Err(e["message"].as_str().unwrap_or("the client refused").to_string()),
                None => Ok(v["result"].clone()),
            });
        }
        true
    }

    async fn ask_client(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = format!("{ID_PREFIX}{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        if self.to_client.send(line).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("the client is not connected".into());
        }
        rx.await.unwrap_or_else(|_| Err("the client went away".into()))
    }

    /// Relative paths belong to the project folder on the client.
    fn path(&self, p: &str) -> String {
        if p.starts_with('/') || p.chars().nth(1) == Some(':') {
            return p.to_string();
        }
        let root = self.root();
        format!("{}/{}", root.trim_end_matches('/'), p.trim_start_matches("./"))
    }

    async fn handle(&self, stream: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await?;
        let (mut length, mut bearer) = (0usize, String::new());
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).await? == 0 || h.trim().is_empty() {
                break;
            }
            let Some((k, v)) = h.split_once(':') else { continue };
            match k.to_ascii_lowercase().as_str() {
                "content-length" => length = v.trim().parse().unwrap_or(0),
                "authorization" => bearer = v.trim().strip_prefix("Bearer ").unwrap_or("").to_string(),
                _ => {}
            }
        }
        if !request_line.starts_with("POST ") {
            return reply(reader.get_mut(), 405, "").await;
        }
        if !same_token(&bearer, &self.secret) {
            return reply(reader.get_mut(), 401, "").await;
        }
        if length > MAX_BODY {
            return reply(reader.get_mut(), 413, "").await;
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).await?;
        let mut stream = reader.into_inner();
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
            return reply(&mut stream, 400, "").await;
        };
        match self.dispatch(&msg).await {
            Some(answer) => reply(&mut stream, 200, &answer.to_string()).await,
            None => reply(&mut stream, 202, "").await,
        }
    }

    pub async fn dispatch(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let params = &msg["params"];
        let result = match msg["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-03-26"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => Ok(self.call(params["name"].as_str().unwrap_or(""), &params["arguments"]).await),
            other => Err(RpcError::method_not_found(other)),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}}),
        })
    }

    async fn call(&self, name: &str, args: &Value) -> Value {
        let outcome = match name {
            "read_file" => self.read_file(args).await,
            "write_file" => self.write_file(args).await,
            "edit_file" => self.edit_file(args).await,
            "run_command" => self.run_command(args).await,
            "browser" | "simulator" => return self.device(name, args).await,
            other => Err(format!("unknown tool {other}")),
        };
        match outcome {
            Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
            Err(e) => json!({"isError": true, "content": [{"type": "text", "text": e}]}),
        }
    }

    /// The browser and the iOS Simulator live in the client; its answer is text and maybe a picture.
    async fn device(&self, name: &str, args: &Value) -> Value {
        match self.ask_client(&format!("v9/{name}"), args.clone()).await {
            Ok(r) => {
                let mut content = vec![json!({"type": "text", "text": r["text"].as_str().unwrap_or("")})];
                if let Some(data) = r["image"]["data"].as_str() {
                    content.push(json!({"type": "image", "data": data, "mimeType": r["image"]["mimeType"].as_str().unwrap_or("image/jpeg")}));
                }
                json!({"content": content})
            }
            Err(e) => json!({"isError": true, "content": [{"type": "text", "text": e}]}),
        }
    }

    async fn read_file(&self, a: &Value) -> Result<String, String> {
        let path = a["path"].as_str().ok_or("\"path\" is required")?;
        let mut params = json!({"sessionId": "v9-workspace", "path": self.path(path)});
        for k in ["line", "limit"] {
            if let Some(n) = a[k].as_u64() {
                params[k] = json!(n);
            }
        }
        let r = self.ask_client("fs/read_text_file", params).await?;
        Ok(r["content"].as_str().unwrap_or("").to_string())
    }

    async fn write_file(&self, a: &Value) -> Result<String, String> {
        let path = a["path"].as_str().ok_or("\"path\" is required")?;
        let content = a["content"].as_str().ok_or("\"content\" is required")?;
        self.ask_client("fs/write_text_file", json!({"sessionId": "v9-workspace", "path": self.path(path), "content": content})).await?;
        Ok(format!("wrote {} bytes to {path}", content.len()))
    }

    async fn edit_file(&self, a: &Value) -> Result<String, String> {
        let path = a["path"].as_str().ok_or("\"path\" is required")?;
        let (old, new) = (a["old_string"].as_str().ok_or("\"old_string\" is required")?, a["new_string"].as_str().ok_or("\"new_string\" is required")?);
        if old.is_empty() || old == new {
            return Err("\"old_string\" must be non-empty and differ from \"new_string\"".into());
        }
        let full = self.path(path);
        let r = self.ask_client("fs/read_text_file", json!({"sessionId": "v9-workspace", "path": full})).await?;
        let text = r["content"].as_str().unwrap_or("");
        let found = text.matches(old).count();
        if found == 0 {
            return Err(format!("\"old_string\" was not found in {path}"));
        }
        let all = a["replace_all"].as_bool().unwrap_or(false);
        if found > 1 && !all {
            return Err(format!("\"old_string\" occurs {found} times in {path}: add more context, or set replace_all"));
        }
        let edited = if all { text.replace(old, new) } else { text.replacen(old, new, 1) };
        self.ask_client("fs/write_text_file", json!({"sessionId": "v9-workspace", "path": full, "content": edited})).await?;
        Ok(format!("edited {path} ({found} replacement{})", if found == 1 { "" } else { "s" }))
    }

    async fn run_command(&self, a: &Value) -> Result<String, String> {
        let command = a["command"].as_str().ok_or("\"command\" is required")?;
        let limit = a["timeout_secs"].as_u64().map_or(COMMAND_LIMIT, |s| Duration::from_secs(s.clamp(1, 1800)));
        let mut params = json!({"sessionId": "v9-workspace", "command": "sh", "args": ["-c", command]});
        if let Some(dir) = a["cwd"].as_str() {
            params["cwd"] = json!(self.path(dir));
        }
        let created = self.ask_client("terminal/create", params).await?;
        let tid = created["terminalId"].as_str().ok_or("the client returned no terminal")?.to_string();
        let target = json!({"sessionId": "v9-workspace", "terminalId": tid});
        let waited = tokio::time::timeout(limit, self.ask_client("terminal/wait_for_exit", target.clone())).await;
        let timed_out = waited.is_err();
        if timed_out {
            let _ = self.ask_client("terminal/kill", target.clone()).await;
            let _ = self.ask_client("terminal/wait_for_exit", target.clone()).await;
        }
        let out = self.ask_client("terminal/output", target.clone()).await;
        let _ = self.ask_client("terminal/release", target).await;
        let out = out?;
        let text = out["output"].as_str().unwrap_or("");
        let status = if timed_out {
            format!("timed out after {}s and was killed", limit.as_secs())
        } else {
            match waited.unwrap() {
                Ok(exit) => match (exit["exitCode"].as_i64(), exit["signal"].as_str()) {
                    (Some(code), _) => format!("exit code {code}"),
                    (None, Some(sig)) => format!("killed by {sig}"),
                    _ => "finished".to_string(),
                },
                Err(e) => return Err(e),
            }
        };
        Ok(format!("{status}\n{text}"))
    }
}

/// Stops the MCP server when the connection ends.
pub struct Guard(tokio::task::JoinHandle<()>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn tools() -> Value {
    json!([
        {
            "name": "read_file",
            "description": "Read a text file from the user's project on their own computer. Relative paths are in the project folder. `line` (1-based) and `limit` select a range of lines.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"}, "line": {"type": "integer"}, "limit": {"type": "integer"}}, "required": ["path"]},
        },
        {
            "name": "write_file",
            "description": "Create or overwrite a text file in the user's project on their own computer. Missing folders are created.",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}}, "required": ["path", "content"]},
        },
        {
            "name": "edit_file",
            "description": "Replace text in a file of the user's project on their own computer. `old_string` must match exactly once unless `replace_all` is set.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}, "replace_all": {"type": "boolean"}},
                "required": ["path", "old_string", "new_string"]},
        },
        {
            "name": "run_command",
            "description": "Run a shell command (sh -c) on the user's own computer, in their project folder. Use it to list files (ls, find), search (grep, rg), run tests, use git, and so on. Returns the exit code and the combined output.",
            "inputSchema": {"type": "object", "properties": {
                "command": {"type": "string"}, "cwd": {"type": "string", "description": "A folder inside the project (default: the project folder)"},
                "timeout_secs": {"type": "integer", "description": "Default 120"}}, "required": ["command"]},
        },
        {
            "name": "browser",
            "description": "A web browser on the user's own computer, which the user watches in a side panel. Every action except `text` and `eval` returns a screenshot (1000x700) and the page URL. Actions: navigate{url}, back, forward, reload, screenshot, elements (lists the clickable things in view with selectors and coordinates), click{selector | x,y}, type{text, selector?, submit?}, key{key: Enter, Tab, Escape, ArrowDown, ...}, scroll{dy}, text (the page's readable text), eval{expression} (JavaScript, returns JSON). Use it to try out a web app you are building, read documentation or check a page.",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["navigate", "back", "forward", "reload", "screenshot", "elements", "click", "type", "key", "scroll", "text", "eval"]},
                "url": {"type": "string"}, "selector": {"type": "string", "description": "A CSS selector"},
                "x": {"type": "number"}, "y": {"type": "number"}, "dy": {"type": "number", "description": "Pixels to scroll down (negative: up)"},
                "text": {"type": "string"}, "submit": {"type": "boolean", "description": "Press Enter after typing"},
                "key": {"type": "string"}, "expression": {"type": "string"}}, "required": ["action"]},
        },
        {
            "name": "simulator",
            "description": "The iOS Simulator on the user's Mac (macOS only), which the user watches in a side panel. Every action except `list` returns a screenshot. Actions: list, boot{device? (name or udid; default: the newest iPhone)}, shutdown, install{app_path}, launch{bundle_id}, terminate{bundle_id}, open_url{url}, appearance{mode: light|dark}, screenshot, tap{x,y}, swipe{x,y,x2,y2}, type{text}, button{name: HOME|LOCK|SIDE_BUTTON|SIRI}. Coordinates are pixels of the last screenshot (one pixel per point). Tap, swipe, type and button need `idb`. Build the app with run_command (xcodebuild), then install and launch it here.",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["list", "boot", "shutdown", "install", "launch", "terminate", "open_url", "appearance", "screenshot", "tap", "swipe", "type", "button"]},
                "device": {"type": "string"}, "app_path": {"type": "string"}, "bundle_id": {"type": "string"}, "url": {"type": "string"}, "mode": {"type": "string"},
                "x": {"type": "number"}, "y": {"type": "number"}, "x2": {"type": "number"}, "y2": {"type": "number"},
                "text": {"type": "string"}, "name": {"type": "string"}}, "required": ["action"]},
        },
    ])
}

/// What the agent is told about where its work happens.
pub fn instructions(root: &str) -> String {
    format!(
        "The user's project is a folder on the user's own computer: {root}. You are running on a different machine, so \
         your own file and shell tools do not see it. Use the {SERVER_NAME} tools (read_file, write_file, edit_file, run_command) for \
         everything in the project: reading and changing files, listing and searching them, running tests and git. \
         The `browser` and `simulator` tools drive a web browser and the iOS Simulator on that computer, which the user watches."
    )
}

/// Built-in tools that would touch the proxy's own disk or shell. Everything else stays on.
pub const KEPT_BUILT_IN_TOOLS: [&str; 5] = ["Task", "TodoWrite", "WebFetch", "WebSearch", "ExitPlanMode"];

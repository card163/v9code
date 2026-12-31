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
use tokio::sync::oneshot;
use v9_core::line_queue::LineSender;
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
    to_client: LineSender,
    pending: Pending,
    activity: Arc<tokio::sync::RwLock<()>>,
    next: AtomicU64,
    /// The project folder on the client, against which relative paths are resolved.
    root: Mutex<String>,
    /// What the client said about its computer: given to whichever agent is working here.
    computer: Mutex<String>,
}

impl Bridge {
    /// Binds a loopback port and serves until the returned guard is dropped.
    pub async fn start(to_client: LineSender) -> std::io::Result<(Arc<Bridge>, Guard)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let bridge = Arc::new(Bridge {
            addr: listener.local_addr()?,
            secret: random_token(),
            to_client,
            pending: Mutex::new(HashMap::new()),
            activity: Arc::default(),
            next: AtomicU64::new(1),
            root: Mutex::new(String::new()),
            computer: Mutex::new(String::new()),
        });
        let server = bridge.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let activity = server.activity.clone().read_owned().await;
                let server = server.clone();
                tokio::spawn(async move {
                    let _activity = activity;
                    let _ = server.handle(stream).await;
                });
            }
        });
        Ok((bridge, Guard(task)))
    }

    pub fn try_idle(&self) -> Option<tokio::sync::RwLockWriteGuard<'_, ()>> {
        self.activity.try_write().ok()
    }

    pub fn set_root(&self, root: &str) {
        *self.root.lock().unwrap() = root.to_string();
    }

    pub fn set_computer(&self, computer: &str) {
        *self.computer.lock().unwrap() = computer.to_string();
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
        if self.to_client.forward(line).await.is_err() {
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
                // an agent that never read the session's system prompt (another agent, switched to mid-thread) still learns this here
                "instructions": instructions(&self.root(), &self.computer.lock().unwrap()),
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools(&self.computer.lock().unwrap())})),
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
            "computer" if !self.computer.lock().unwrap().contains(MAC_TOOLS) => Err("Computer requires a macOS client".into()),
            "cli" | "documents" | "pdf" | "spreadsheets" | "computer" | "ask_user" | "browser" | "simulator" | "terminal" | "app" | "http" | "skill" => return self.device(name, args).await,
            other => Err(format!("unknown tool {other}")),
        };
        match outcome {
            Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
            Err(e) => json!({"isError": true, "content": [{"type": "text", "text": e}]}),
        }
    }

    /// The browser and the iOS Simulator live in the client; its answer is text and maybe a picture.
    async fn device(&self, name: &str, args: &Value) -> Value {
        let mut params = args.clone();
        if let Some(fields) = params.as_object_mut() {
            fields.remove("purpose");
        }
        match self.ask_client(&format!("v9/{name}"), params).await {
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

const ASK_RULE: &str = "When a user choice is needed, call ask_user with the question and options instead of printing a list or using another question tool. Wait for the answer before proceeding. Never use it for permissions or secrets.";

const SHEETS_TOOL: &str = "Use spreadsheets for Excel .xlsx workbooks.\n";
const WINDOWS_DOCS: &str = "Use documents for Word and text files and pdf for PDF files. RTF edits save plain text formatting.\n";
const MAC_TOOLS: &str = "Use documents for Word and text files, pdf for PDF files, and computer for Mac apps.\n";

/// Opens the block of `describe_computer` that lists the user's skills, one `- name: description` line each.
/// It is always last, so what is before it is the facts about the computer and what is after it the skills.
const SKILL_HEAD: &str = "Skills on this computer:\n";

/// At most this many skills, and this much of each description, are taken from what a client says.
const MAX_SKILLS: usize = 60;
const MAX_SKILL_DESCRIPTION: usize = 300;
const MAX_SKILL_TEXT: usize = 16_000;

/// The facts about the computer, and the list of skills that follows them.
fn split_skills(computer: &str) -> (&str, &str) {
    match computer.find(SKILL_HEAD) {
        Some(at) => (&computer[..at], &computer[at + SKILL_HEAD.len()..]),
        None => (computer, ""),
    }
}

/// One line of at most `max` characters, without control characters.
fn plain_line(s: &str, max: usize) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max { format!("{}…", flat.chars().take(max - 1).collect::<String>().trim_end()) } else { flat }
}

/// The skills a client announced (`[{name, description}]`) as lines of text; empty when there are none.
fn describe_skills(list: &Value) -> String {
    let mut lines = String::new();
    for item in list.as_array().into_iter().flatten().take(MAX_SKILLS) {
        let name = plain_line(item["name"].as_str().unwrap_or(""), 64);
        if name.is_empty() || lines.len() > MAX_SKILL_TEXT {
            continue;
        }
        let description = plain_line(item["description"].as_str().unwrap_or(""), MAX_SKILL_DESCRIPTION);
        lines.push_str(&format!("- {name}: {description}\n"));
    }
    if lines.is_empty() { String::new() } else { format!("{SKILL_HEAD}{lines}") }
}

fn tools(computer: &str) -> Value {
    // the skills are told once, on their own tool; the other tools carry the facts about the computer
    let (computer, skills) = split_skills(computer);
    let mut list = json!([
        {
            "name": "cli",
            "description": "Manage CLI plugins and interval tasks on the user's computer. Pass argv as an array: list; register id executable; enable/disable/remove id; run id args...; schedule task plugin interval-seconds args...; pause/resume/unschedule task; tick. Desktop runs due tasks automatically while open. Permission fence: commands that only read run freely; except writing in DingTalk chats (dingtalk chat +send-to-group, +messages-send, +messages-reply, +dm), which the user allowed without approval, a run that changes something (sends in bulk, creates, updates, deletes, v8ctl exec ...) is refused and becomes an approval request the user answers in V9 Code, after which you run the same command again once. Tasks that change things also need the user's authorization. register/enable/disable/remove are the user's alone. Registered programs are generally not on the PATH (the plugins registered on this computer are listed in the description of the computer; if unsure, run `list`): a plugin id stands for its program (`dws` is plugin `dingtalk`, `v8ctl` is plugin `v8`), so a skill's `dws chat +at-me` is run as args [\"run\",\"dingtalk\",\"chat\",\"+at-me\"]. Platform login is done through a terminal. Output is capped; commands time out after 300 seconds.",
            "inputSchema": {"type":"object","properties":{"args":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["args"]}
        },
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
            "description": "A Playwright-driven Chromium browser on the user's own computer, which the user watches in a side panel (the panel opens by itself when the browser starts). Every action except `text` and `eval` returns a screenshot at the current viewport size and the page URL. Actions: navigate{url}, back, forward, reload, screenshot, elements (lists the clickable things in view with selectors and coordinates), click{selector | x,y}, type{text, selector?, submit?}, key{key: Enter, Tab, Escape, ArrowDown, ...}, scroll{dy}, text (the page's readable text), snapshot (the page's accessibility tree, as text), eval{expression} (JavaScript, returns JSON). Use it to try out a web app you are building, read documentation or check a page.",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["navigate", "back", "forward", "reload", "screenshot", "elements", "click", "type", "key", "scroll", "text", "snapshot", "eval"]},
                "url": {"type": "string"}, "selector": {"type": "string", "description": "A CSS selector"},
                "x": {"type": "number"}, "y": {"type": "number"}, "dy": {"type": "number", "description": "Pixels to scroll down (negative: up)"},
                "text": {"type": "string"}, "submit": {"type": "boolean", "description": "Press Enter after typing"},
                "key": {"type": "string"}, "expression": {"type": "string"}}, "required": ["action"]},
        },
        {
            "name": "http",
            "description": "Makes an HTTP(S) request from the user's own computer (not from this machine), so it reaches what their network reaches: their servers, intranet pages, local dev servers, or any site; and the IP it shows is theirs. Use it to call APIs, check that a site or endpoint is up, fetch a page or JSON, or find the user's public IP. Returns the status line, headers and the body as text (cut at max_bytes; binary answers are not shown). A redirect to the same host is followed; one to another host is reported, not followed. `method` is GET (default), HEAD, POST, PUT, PATCH or DELETE; `headers` is an object; `body` is a string, or any JSON value that is sent as its JSON text (add a Content-Type header yourself). The user must have allowed network requests in Settings and is asked before the first request to a host and before any request that changes something; if they decline, do not retry the same request.",
            "inputSchema": {"type": "object", "properties": {
                "url": {"type": "string"}, "method": {"type": "string", "enum": ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"]},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}}, "body": {},
                "timeout_secs": {"type": "integer"}, "max_bytes": {"type": "integer"}}, "required": ["url"]},
        },
        {
            "name": "app",
            "description": "Operate the V9 Code window on the user's own computer: see which thread, panes and files are open, switch side panes and threads, open a project file in the editor, put text in the message box (it is never sent for you), or open sub-threads for the parts of a big task (spawn_thread, then read each with thread_status; they run side by side, on this agent or another one named in `agent`; op state lists the agents). It also turns a voice message or other audio file into text (transcribe_audio, offline, no permission asked). Call it with op \"list\" first: the app tells you what it offers, and more operations may appear over time. The user must have allowed this in Settings.",
            "inputSchema": {"type": "object", "properties": {
                "op": {"type": "string", "description": "An operation name from op \"list\" (list, state, open_pane, close_pane, select_thread, open_file, prefill_prompt, spawn_thread, thread_status, ...)"},
                "args": {"type": "object", "description": "The operation's arguments"}}, "required": ["op"]},
        },
        {
            "name": "terminal",
            "description": "Terminals on the user's own computer, for work that keeps running or needs back-and-forth (a dev server, a test watcher, ssh, vim, a REPL, a prompt that asks questions); use run_command for one-off commands. You work in terminals of your own, which run unseen: open as many as you have separate tasks and give each a name (`terminal`, default \"main\"; e.g. \"server\", \"tests\", \"ssh\"), up to 8, and close them when done. Do not use one terminal for two jobs. The user also has terminal tabs of their own in their panel: `list` shows them as \"panel 1\", \"panel 2\", ... and marks the one in front, which is what the user is looking at. When the user says they typed, logged in or ran something in their terminal, look at THEIR tab (read with no `terminal` reads the one in front; or name it, e.g. \"panel 1\"), not at your own. You may type into a panel tab too (the user is asked), but only the user closes it. Every action returns that terminal's screen text, and says whether it is yours or the user's. Actions: open{terminal?, cwd?}, send{terminal?, text, enter? (default true), cwd? (for a new terminal)}, key{terminal?, key: Enter, Tab, Escape, Backspace, Up, Down, Left, Right, Ctrl+C, Ctrl+D, ...}, read{terminal? (none: the one in front in the user's panel, else main)}, wait{terminal? (same default), until? (text to wait for), idle_ms?, timeout_secs?}, list, close{terminal?}, show{terminal?}. Use `show` only when the user has to take part (a password, a login, a question only they can answer): the terminal then appears in their terminal panel, where they see it and type into it; then use wait/read to continue. The user must have allowed terminals in Settings and is asked before anything is typed; if they decline, do not retry the same input.",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["open", "send", "key", "read", "wait", "list", "close", "show"]},
                "terminal": {"type": "string", "description": "A name for this terminal (default main)"}, "cwd": {"type": "string"},
                "text": {"type": "string"}, "enter": {"type": "boolean"}, "key": {"type": "string"},
                "until": {"type": "string"}, "idle_ms": {"type": "integer"}, "timeout_secs": {"type": "integer"}, "wait_secs": {"type": "integer"}}, "required": ["action"]},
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
    ]);
    if computer.contains(MAC_TOOLS) || computer.contains(WINDOWS_DOCS) {
        for (name, description, actions) in [
            ("documents", "Read, create, append or replace the first match in project .docx, .rtf, .txt or .md files. Supply text for writes and find for replace. Complex Word formatting may change.", vec!["read","create","append","replace"]),
            ("pdf", "Create a new PDF from text, read selectable text (optional 1-based page), or verify that the PDF opens and has valid page bounds.", vec!["create","read","verify"]),
            ("computer", "List running Mac apps, or specify bundle_id to launch, activate, hide, type text or click at screen coordinates in points. Input requires Accessibility and an active target. User confirmation required.", vec!["list","launch","activate","hide","type","click"]),
        ] {
            if name == "computer" && !computer.contains(MAC_TOOLS) { continue; }
            let mut properties = json!({"action":{"type":"string","enum":actions},"text":{"type":"string"}});
            let mut required = vec!["action"];
            if name == "computer" {
                properties["bundle_id"] = json!({"type":"string"});
                for key in ["x","y"] { properties[key] = json!({"type":"number"}); }
            } else {
                required.push("path");
                properties["path"] = json!({"type":"string","minLength":1});
                if name == "pdf" { properties["page"] = json!({"type":"integer","minimum":1}); }
                else { properties["find"] = json!({"type":"string"}); }
            }
            list.as_array_mut().unwrap().push(json!({"name":name,"description":description,
                "inputSchema":{"type":"object","required":required,"properties":properties}}));
        }
    }
    if computer.contains(SHEETS_TOOL) {
        list.as_array_mut().unwrap().push(json!({
            "name":"spreadsheets",
            "description":"Create, read, write, append or verify project .xlsx workbooks. Defaults to active sheet. Create never overwrites. Write replaces cells starting at start, append adds rows below existing data. Use rows of strings, numbers, booleans, null (clear), or explicit formula objects. Reads return formulas, not calculated results. Advanced Excel features may change on save.",
            "inputSchema":{"type":"object","required":["action","path"],"properties":{
                "action":{"type":"string","enum":["create","read","write","append","verify"]},
                "path":{"type":"string","minLength":1},
                "sheet":{"type":"string","minLength":1},
                "range":{"type":"string","description":"Read an A1 range, e.g. A1:D20. Maximum 50000 cells."},
                "start":{"type":"string","description":"First cell for create/write, e.g. B3. Defaults to A1."},
                "rows":{"type":"array","items":{"type":"array","minItems":1,"items":{"anyOf":[
                    {"type":"string"},{"type":"number"},{"type":"boolean"},{"type":"null"},
                    {"type":"object","required":["formula"],"properties":{"formula":{"type":"string","pattern":"^="}},"additionalProperties":false}
                ]}}}
            }}
        }));
    }
    if computer.contains(ASK_RULE) {
        list.as_array_mut().unwrap().push(json!({
            "name": "ask_user",
            "description": "Show a single-choice dialog and return the selected text during this turn. Each option may include a short title followed by a newline and a helpful description. Cancellation means no choice was made.",
            "inputSchema": {"type": "object", "required": ["question", "options"], "properties": {
                "question": {"type": "string", "minLength": 1, "maxLength": 500},
                "options": {"type": "array", "minItems": 2, "maxItems": 10, "uniqueItems": true,
                    "items": {"type": "string", "minLength": 1, "maxLength": 600}}
            }}
        }));
    }
    if !skills.trim().is_empty() {
        list.as_array_mut().unwrap().push(json!({
            "name": "skill",
            "description": format!("The user's skills: instructions for kinds of task, kept on their own computer. When a task matches a skill's description, call this with the skill's `name`, read what it returns and follow it. \
                With `file` it reads one of the files that go with the skill (the first call names them). A script of a skill runs with run_command, by its full path. \
                Skills (name: when to use it):\n{skills}"),
            "inputSchema": {"type": "object", "required": ["name"], "properties": {
                "name": {"type": "string", "description": "The skill's name, as listed"},
                "file": {"type": "string", "description": "A file that goes with the skill, relative to its folder"}}},
        }));
    }
    for tool in list.as_array_mut().unwrap() {
        if tool["name"] != "ask_user" {
            tool["inputSchema"]["properties"]["purpose"] = json!({
                "type": "string", "maxLength": 180,
                "description": "Short user-facing sentence in the user's language naming the action, target and specific goal. Example: Read ui.rs to locate the stop button. Omit secrets, raw commands and private reasoning."
            });
        }
    }
    // the facts about this computer sit on the tools that act on it, where every agent reads them
    if !computer.is_empty() {
        for tool in list.as_array_mut().into_iter().flatten() {
            if matches!(tool["name"].as_str(), Some("run_command" | "terminal")) {
                let d = format!("{} {}", tool["description"].as_str().unwrap_or(""), computer.replace('\n', " ").trim());
                tool["description"] = json!(d);
            }
        }
    }
    list
}

/// What the agent is told about where its work happens.
pub fn instructions(root: &str, computer: &str) -> String {
    let (computer, skills) = split_skills(computer);
    let computer = if skills.trim().is_empty() { computer.to_string() } else { format!("{computer}The user has skills on this computer: see the `skill` tool.\n\n") };
    format!(
        "The user's project is a folder on the user's own computer: {root}. You are running on a different machine, so \
         your own file and shell tools do not see it. Use the {SERVER_NAME} tools (read_file, write_file, edit_file, run_command) for \
         everything in the project: reading and changing files, listing and searching them, running tests and git. \
         For each workspace tool that accepts purpose, supply it in the user's language. Describe the concrete task outcome or check for this call. \
         The `browser` and `simulator` tools drive a web browser and the iOS Simulator on that computer, which the user watches; the `terminal` tool runs shells there that you work in unseen. \
         Anything about the user's computer (its IP address, files, installed tools, running processes, system state) is answered by running a command there with run_command or terminal, never by asking the user to run it and never from this machine.\n\n{computer}{}",
        v9_core::acp::PLAN_RULE
    )
}

/// The client's own description of its computer, turned into guidance for the agent. Only short plain
/// strings are taken, so what a client sends cannot grow into an arbitrary prompt.
/// The CLI plugins the user registered, one line each, with what the well-known ones are for. Empty when none.
fn describe_cli(list: &Value) -> String {
    let clean = |v: &Value, n: usize| -> String { v.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(n).collect() };
    let mut lines = String::new();
    for item in list.as_array().into_iter().flatten().take(30) {
        let (id, exe) = (clean(&item["id"], 60), clean(&item["executable"], 200));
        if id.is_empty() {
            continue;
        }
        let hint = match (id.as_str(), exe.rsplit('/').next().unwrap_or("")) {
            ("xhs" | "xiaohongshu", _) | (_, "xhs") => " - Xiaohongshu (小红书, RED): `search <keyword> --json`, `read <note_id> [--comments]`, `feed`, `topics <keyword>`, `user <user_id>`, `user-posts <user_id>`, `favorites`, `status`, `whoami`; add --json for data. like/favorite/comment/post/login change things and need the user's approval.",
            ("dingtalk", _) | (_, "dws") => " - DingTalk (钉钉)",
            ("telegram", _) | (_, "tg") => " - Telegram (your own account)",
            ("v8", _) | (_, "v8ctl") => " - V8 server operations",
            _ => "",
        };
        let state = if item["enabled"].as_bool().unwrap_or(false) { "" } else { " (disabled: the user must enable it)" };
        lines.push_str(&format!("- {id}{state}{hint}\n"));
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("CLI plugins the user registered (run them with the `cli` tool, args [\"run\", \"<id>\", ...]; the id stands for the program, which is not on the PATH, so do not look for it with run_command or say there is no CLI):\n{lines}")
}

pub fn describe_computer(info: &Value) -> String {
    let text = |k: &str| -> String { info[k].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(200).collect() };
    let os = text("os");
    if os.is_empty() {
        return String::new();
    }
    let (arch, shell, home, folder) = (text("arch"), text("shell"), text("home"), text("folder"));
    let unix = os != "Windows";
    let mut out = format!("The user's computer: {os} ({arch}); its terminals start {shell}");
    if !home.is_empty() {
        out.push_str(&format!("; home folder {home}"));
    }
    if !folder.is_empty() && folder != "/" {
        out.push_str(&format!("; this conversation works in {folder}"));
    }
    out.push_str(".\n");
    if os == "macOS" && info["mac_plugins"] == json!(true) {
        out.push_str(MAC_TOOLS);
    } else if os == "Windows" && info["document_plugins"] == json!(true) {
        out.push_str(WINDOWS_DOCS);
    }
    if info["spreadsheets"] == json!(true) {
        out.push_str(SHEETS_TOOL);
    }
    if info["terminal"] == json!(true) {
        out.push_str("How to work there: run one-off commands with run_command. For anything that runs longer, needs a shell session (cd, environment, ssh, a dev server) or must be watched, open a terminal with the `terminal` tool, named for the job (one terminal per task, e.g. \"build\", \"server\", \"ssh-prod\"); send commands, then read or wait for the result. Terminals are unseen by default: use action show only when the user must type something themselves (a password, a login code, a confirmation). Commands need the shell's syntax for this system");
        out.push_str(if unix { " (POSIX shell)." } else { " (Windows: cmd or PowerShell syntax, not bash)." });
        out.push_str(" Before typing into a terminal, read it to see where it is and what it is waiting for; if the user says they did something in their own terminal tab, read their tab (`list` shows it as \"panel N\").\n");
    } else {
        out.push_str("The user has not allowed the `terminal` tool, so use run_command for commands there.\n");
    }
    if info["ask_user"] == json!(true) {
        out.push_str(ASK_RULE);
        out.push('\n');
    }
    if info["http"] == json!(true) {
        out.push_str("The `http` tool makes web requests from this computer: use it for APIs, endpoint checks and the user's public IP, instead of a shell `curl`.\n");
    }
    if info["app"] == json!(true) {
        out.push_str("The `app` tool operates the V9 client's window (call op list first).\n");
    }
    out.push_str(&describe_cli(&info["cli"]));
    out.push('\n');
    // last: `split_skills` takes everything after this line for the skills
    out.push_str(&describe_skills(&info["skills"]));
    out
}

/// Built-in tools that would touch the proxy's own disk or shell. Everything else stays on.
pub const KEPT_BUILT_IN_TOOLS: [&str; 5] = ["Task", "TodoWrite", "WebFetch", "WebSearch", "ExitPlanMode"];

/// Denied outright as well, in case `tools` is ignored or widened by a settings file on this machine.
pub const BLOCKED_BUILT_IN_TOOLS: [&str; 11] =
    ["Bash", "BashOutput", "KillShell", "Read", "Write", "Edit", "MultiEdit", "NotebookEdit", "Glob", "Grep", "LS"];

/// Variables of the proxy process that an agent (and so a client) must never see.
pub const SECRET_ENV: [&str; 3] = ["V9_TOKEN", "V9_AGENT", "V9_AGENTS_FILE"];

/// Makes a session request safe to hand to an agent that runs on this machine on behalf of a remote client:
/// - `mcpServers`: only HTTP/SSE servers stay. A stdio entry is a command line, so the client would pick what runs here.
/// - `_meta`: dropped, since it carries the agent's own options (tools, permission mode, hooks, env, executable).
///   The proxy then sets the options it wants: the built-in file and shell tools that touch this disk are off.
pub fn lock_down(params: &mut serde_json::Map<String, Value>) {
    if let Some(list) = params.get_mut("mcpServers").and_then(Value::as_array_mut) {
        list.retain(|s| s.get("command").is_none() && matches!(s["type"].as_str(), Some("http" | "sse")));
    }
    params.insert("_meta".into(), json!({"claudeCode": {"options": {
        "tools": KEPT_BUILT_IN_TOOLS,
        "disallowedTools": BLOCKED_BUILT_IN_TOOLS,
    }}}));
}

#[test]
fn the_skills_a_client_has_are_listed_on_their_own_tool() {
    let info = json!({"os": "macOS", "terminal": true, "skills": [
        {"name": "pdf", "description": "Makes\n PDFs   from text"},
        {"name": "  ", "description": "no name: dropped"},
        {"name": "long", "description": "x".repeat(1000)},
    ]});
    let text = describe_computer(&info);
    let (facts, skills) = split_skills(&text);
    assert!(facts.contains("The user's computer: macOS") && !facts.contains("pdf"), "{facts}");
    assert!(skills.starts_with("- pdf: Makes PDFs from text\n"), "{skills}");
    assert!(!skills.contains("dropped"));
    assert!(skills.lines().all(|l| l.chars().count() < 400), "descriptions are cut");
    let list = tools(&text);
    let tool = list.as_array().unwrap().iter().find(|t| t["name"] == "skill").expect("the skill tool");
    assert!(tool["description"].as_str().unwrap().contains("- pdf: Makes PDFs from text"));
    assert_eq!(tool["inputSchema"]["required"], json!(["name"]));
    // the list is told once: not on the shell tools, not in the instructions
    let shell = list.as_array().unwrap().iter().find(|t| t["name"] == "run_command").unwrap();
    assert!(shell["description"].as_str().unwrap().contains("macOS") && !shell["description"].as_str().unwrap().contains("Makes PDFs"));
    let said = instructions("/p", &text);
    assert!(said.contains("`skill` tool") && !said.contains("Makes PDFs"), "{said}");
    // no skills, no tool; more than MAX_SKILLS are cut
    let none = tools(&describe_computer(&json!({"os": "macOS", "skills": []})));
    assert!(none.as_array().unwrap().iter().all(|t| t["name"] != "skill"));
    let many: Vec<Value> = (0..100).map(|i| json!({"name": format!("s{i}"), "description": "d"})).collect();
    assert_eq!(split_skills(&describe_computer(&json!({"os": "macOS", "skills": many}))).1.lines().count(), MAX_SKILLS);
}

#[test]
fn mac_plugin_discovery() {
    for enabled in [false, true] {
        let list = tools(&describe_computer(&json!({"os":"macOS","mac_plugins":enabled})));
        let has = |name: &str| list.as_array().unwrap().iter().any(|t| t["name"] == name);
        assert!(has("browser"));
        assert!(!has("spreadsheets"));
        let sheets = tools(&describe_computer(&json!({"os":"Linux","spreadsheets":enabled})));
        assert_eq!(sheets.as_array().unwrap().iter().any(|t| t["name"] == "spreadsheets"), enabled);
        for name in ["documents", "pdf", "computer"] {
            assert_eq!(has(name), enabled);
        }
    }
}

#[test]
fn windows_document_discovery() {
    for enabled in [false, true] {
        let info = json!({"os":"Windows","mac_plugins":true,"document_plugins":enabled});
        let list = tools(&describe_computer(&info));
        let has = |name: &str| list.as_array().unwrap().iter().any(|t| t["name"] == name);
        assert_eq!(has("documents"), enabled);
        assert_eq!(has("pdf"), enabled);
        assert!(!has("computer"));
    }
}

#[test]
fn cli_tool_accepts_argv_on_every_platform() {
    for os in ["macOS", "Windows", "Linux"] {
        let list = tools(&describe_computer(&json!({"os": os})));
        let cli = list.as_array().unwrap().iter().find(|tool| tool["name"] == "cli").unwrap();
        assert_eq!(cli["inputSchema"]["required"], json!(["args"]));
        assert_eq!(cli["inputSchema"]["properties"]["args"]["items"]["type"], "string");
    }
}

#[test]
fn the_registered_cli_plugins_are_listed_for_the_agent() {
    let info = json!({"os": "macOS", "cli": [
        {"id": "xhs", "executable": "/Users/a/.local/bin/xhs", "enabled": true},
        {"id": "mine", "executable": "/opt/mine", "enabled": false},
        {"id": "", "executable": "x", "enabled": true},
    ], "skills": [{"name": "s", "description": "d"}]});
    let text = describe_computer(&info);
    assert!(text.contains("- xhs - Xiaohongshu") && text.contains("search <keyword> --json"), "{text}");
    assert!(text.contains("- mine (disabled: the user must enable it)"), "{text}");
    assert!(text.contains("args [\"run\", \"<id>\", ...]"), "{text}");
    // the skills still come last
    assert!(text.find("CLI plugins").unwrap() < text.find("- s: d").unwrap(), "{text}");
    assert!(!describe_computer(&json!({"os": "macOS", "cli": []})).contains("CLI plugins"));
    assert!(!describe_computer(&json!({"os": "macOS"})).contains("CLI plugins"));
}

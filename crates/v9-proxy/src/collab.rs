//! Agent-to-agent collaboration. The proxy runs a small MCP server (HTTP, loopback only)
//! and hands it to every agent it starts. Its tools let an agent see which agents this
//! proxy offers and delegate a prompt to one of them, local or on a chained proxy.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use v9_core::acp::{self, Update};
use v9_core::client::{AcpClient, Incoming};
use v9_core::net::{random_token, same_token};
use v9_core::rpc::RpcError;

use crate::config::{Config, Kind};
use crate::log;
use crate::relay::open_agent;

pub const SERVER_NAME: &str = "v9-collab";
const DEPTH_HEADER: &str = "x-v9-depth";
const MAX_BODY: usize = 1 << 20;

pub struct Collab {
    addr: SocketAddr,
    secret: String,
    cfg: Arc<Config>,
}

impl Collab {
    /// Binds a loopback port and serves until the process ends.
    pub async fn start(cfg: Arc<Config>) -> std::io::Result<Arc<Collab>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let collab = Arc::new(Collab { addr: listener.local_addr()?, secret: random_token(), cfg });
        let server = collab.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move {
                    let _ = server.handle(stream).await;
                });
            }
        });
        Ok(collab)
    }

    /// The ACP `mcpServers` entry for an agent whose delegations run at `depth`.
    pub fn mcp_entry(&self, depth: u32) -> Value {
        json!({
            "type": "http",
            "name": SERVER_NAME,
            "url": format!("http://{}/mcp", self.addr),
            "headers": [
                {"name": "Authorization", "value": format!("Bearer {}", self.secret)},
                {"name": DEPTH_HEADER, "value": depth.to_string()},
            ],
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    async fn handle(&self, stream: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await?;
        let (mut length, mut bearer, mut depth) = (0usize, String::new(), 0u32);
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).await? == 0 || h.trim().is_empty() {
                break;
            }
            let Some((k, v)) = h.split_once(':') else { continue };
            let v = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "content-length" => length = v.parse().unwrap_or(0),
                "authorization" => bearer = v.strip_prefix("Bearer ").unwrap_or("").to_string(),
                DEPTH_HEADER => depth = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        let mut stream = reader.get_mut();
        if !request_line.starts_with("POST ") {
            return reply(&mut stream, 405, "").await;
        }
        if !same_token(&bearer, &self.secret) {
            return reply(&mut stream, 401, "").await;
        }
        if length > MAX_BODY {
            return reply(&mut stream, 413, "").await;
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).await?;
        let mut stream = reader.into_inner();
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
            return reply(&mut stream, 400, "").await;
        };
        match self.dispatch(&msg, depth).await {
            Some(answer) => reply(&mut stream, 200, &answer.to_string()).await,
            None => reply(&mut stream, 202, "").await,
        }
    }

    /// `None` for notifications, which get no JSON-RPC answer.
    pub async fn dispatch(&self, msg: &Value, depth: u32) -> Option<Value> {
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
            "tools/call" => Ok(self.call(params["name"].as_str().unwrap_or(""), &params["arguments"], depth).await),
            other => Err(RpcError::method_not_found(other)),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}}),
        })
    }

    async fn call(&self, name: &str, args: &Value, depth: u32) -> Value {
        let outcome = match name {
            "v9_list_agents" => Ok(self.list_agents()),
            "v9_ask_agent" => {
                let agent = args["agent"].as_str().unwrap_or("");
                let prompt = args["prompt"].as_str().unwrap_or("");
                if agent.is_empty() || prompt.is_empty() {
                    Err("both \"agent\" and \"prompt\" are required".to_string())
                } else {
                    let limit = Duration::from_secs(self.cfg.collab_timeout_secs);
                    match tokio::time::timeout(limit, self.ask(agent, prompt, args["cwd"].as_str(), depth)).await {
                        Ok(r) => r,
                        Err(_) => Err(format!("{agent} did not finish within {}s", self.cfg.collab_timeout_secs)),
                    }
                }
            }
            other => Err(format!("unknown tool {other}")),
        };
        match outcome {
            Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
            Err(e) => json!({"isError": true, "content": [{"type": "text", "text": e}]}),
        }
    }

    fn list_agents(&self) -> String {
        self.cfg
            .agents
            .iter()
            .map(|a| match &a.kind {
                Kind::Local { .. } => format!("{} (local)", a.name),
                Kind::Upstream(l) => format!("{} (chained to {})", a.name, l.address),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Runs one prompt on another agent and returns everything it said. `depth` is how far
    /// into a delegation chain the caller already is.
    pub async fn ask(&self, agent: &str, prompt: &str, cwd: Option<&str>, depth: u32) -> Result<String, String> {
        if depth > self.cfg.max_depth {
            return Err("delegation is nested too deeply".into());
        }
        let target = self.cfg.find_agent(Some(agent)).ok_or_else(|| format!("no agent named {agent:?}"))?.clone();
        log!("delegating to {} (depth {depth})", target.name);
        let (lines, _child) = open_agent(&self.cfg, &target, depth).await?;

        let approve = self.cfg.collab_approve;
        let collected = Arc::new(std::sync::Mutex::new(String::new()));
        let sink = collected.clone();
        // Process updates on the RPC reader so the final response cannot overtake
        // queued text. A weak reference lets dropping the client stop the transport.
        let client = Arc::new_cyclic(|weak: &std::sync::Weak<AcpClient>| {
            let responder = weak.clone();
            AcpClient::with_handler(lines, move |event| {
                let respond = |id, result| {
                    if let Some(client) = responder.upgrade() {
                        client.respond(id, result);
                    }
                };
                match event {
                    Incoming::Notification { method, params } if method == "session/update" => {
                        if let Some((_, Update::AgentText(t))) = acp::parse_update(&params) {
                            sink.lock().unwrap().push_str(&t);
                        }
                    }
                    Incoming::Request { id, method, params } if method == "session/request_permission" => {
                        let answer = acp::parse_permission(&params).and_then(|p| {
                            let kinds: &[&str] = if approve { &["allow_once", "allow_always"] } else { &["reject_once", "reject_always"] };
                            acp::pick_option(&p.options, kinds).map(|o| acp::permission_selected(&o.id))
                        });
                        respond(id, Ok(answer.unwrap_or_else(acp::permission_cancelled)));
                    }
                    Incoming::Request { id, method, .. } => respond(id, Err(RpcError::method_not_found(&method))),
                    _ => {}
                }
            })
        });

        let run = async {
            let rpc = |e: RpcError| e.to_string();
            client.request("initialize", acp::initialize_params("v9-collab", env!("CARGO_PKG_VERSION"))).await.map_err(rpc)?;
            let sealed = matches!(target.kind, Kind::Local { .. }) && !self.cfg.host_tools;
            let dir = cwd.filter(|_| !sealed).map(String::from).unwrap_or_else(|| self.cfg.agent_cwd());
            let mut servers = Vec::new();
            if self.cfg.collab && depth < self.cfg.max_depth {
                servers.push(self.mcp_entry(depth + 1));
            }
            let mut new = acp::new_session_params(&dir, servers);
            // a delegated agent that runs here gets no shell or file tools of this machine either
            if sealed {
                if let Some(p) = new.as_object_mut() {
                    crate::workspace::lock_down(p);
                }
            }
            let session = client.request("session/new", new).await.map_err(rpc)?;
            let session_id = session["sessionId"].as_str().ok_or("the agent returned no session id")?.to_string();
            client.request("session/prompt", acp::prompt_params(&session_id, prompt)).await.map_err(rpc)?;
            Ok::<_, String>(())
        };
        run.await?;
        let text = std::mem::take(&mut *collected.lock().unwrap());
        Ok(if text.is_empty() { "(the agent replied with no text)".into() } else { text })
    }
}

fn tools() -> Value {
    json!([
        {
            "name": "v9_list_agents",
            "description": "List the agents this V9 proxy can delegate work to.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "v9_ask_agent",
            "description": "Delegate a self-contained prompt to another agent and return its full reply. The other agent has no memory of this conversation, so include everything it needs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Agent name from v9_list_agents"},
                    "prompt": {"type": "string", "description": "What to ask"},
                    "cwd": {"type": "string", "description": "Working directory for the other agent (optional)"},
                },
                "required": ["agent", "prompt"],
            },
        },
    ])
}

pub(crate) async fn reply<W: AsyncWriteExt + Unpin>(w: &mut W, status: u16, body: &str) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    w.write_all(head.as_bytes()).await?;
    w.write_all(body.as_bytes()).await?;
    w.flush().await
}

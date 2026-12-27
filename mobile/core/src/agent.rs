//! The platform-agent mode: chatting with an agent the platform gives the user, with no computer in between.
//!
//! Each conversation has a worker thread that connects to the platform's relay for the agent
//! (`/ws/preset/{id}`, with the user's own platform token: the proxy's address and token stay on the platform),
//! speaks ACP over it, and reports what happens as events. The app side turns the events into the same
//! conversation items a computer sends, so the screens that show a computer's threads show these as well.

use serde_json::{json, Value as V};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc as tmpsc;
use v9_core::{
    acp::{self, ChoiceKind, Choices, Update},
    client::{AcpClient, Incoming},
    link::ProxyLink,
    rpc::RpcError,
    transport::connect_ws,
};

type R<T> = Result<T, String>;

/// An agent the platform lets this user use.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub agent: String,
}

pub enum Cmd {
    Prompt(String),
    Cancel,
    /// Answers a permission request of the agent: the option picked, or none to refuse.
    Answer { id: V, option: Option<String> },
    Choose { kind: ChoiceKind, via: acp::Via, value: String },
}

enum Ev {
    Ready { choices: Choices },
    Update(Update),
    Permission { id: V, request: acp::PermissionRequest },
    Done(String),
    Failed(String),
    Closed,
}

/// What the platform and the proxy say when they refuse, in words a person can act on.
pub fn connect_note(e: &str) -> String {
    let code = |c: &str| e.contains(&format!("({c})")) || e.contains(&format!("HTTP {c}"));
    if code("401") {
        "平台拒绝了这次连接，请重新登录".into()
    } else if code("404") {
        "这个智能体当前不可用，可能已被管理员收回".into()
    } else if code("503") {
        "智能体正忙，请稍后再试".into()
    } else if code("502") || code("504") {
        "智能体暂时无法连接，请稍后再试".into()
    } else if code("429") {
        "同时打开的对话太多，请先关闭一些".into()
    } else {
        format!("连接智能体失败 · {e}")
    }
}

/// `https://host` -> `wss://host/ws/preset/<id>`
pub fn relay_address(base: &str, preset: &str) -> String {
    let base = base.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    format!("{}/ws/preset/{preset}", base.trim_end_matches('/'))
}

fn spawn(link: ProxyLink) -> (tmpsc::UnboundedSender<Cmd>, mpsc::Receiver<Ev>) {
    let (cmd_tx, mut cmd_rx) = tmpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            let _ = ev_tx.send(Ev::Failed("无法启动网络".into()));
            return;
        };
        runtime.block_on(async {
            if let Err(e) = run(&link, &mut cmd_rx, &ev_tx).await {
                let _ = ev_tx.send(Ev::Failed(e));
            }
            let _ = ev_tx.send(Ev::Closed);
        });
    });
    (cmd_tx, ev_rx)
}

async fn run(link: &ProxyLink, cmds: &mut tmpsc::UnboundedReceiver<Cmd>, events: &mpsc::Sender<Ev>) -> R<()> {
    let lines = match tokio::time::timeout(Duration::from_secs(20), connect_ws(link)).await {
        Ok(Ok(lines)) => lines,
        Ok(Err(e)) => return Err(connect_note(&e)),
        Err(_) => return Err("连接智能体超时".into()),
    };
    let (client, mut incoming) = AcpClient::new(lines);
    let rpc = |e: RpcError| e.to_string();
    client.request("initialize", acp::initialize_params("v9-mobile", env!("CARGO_PKG_VERSION"))).await.map_err(rpc)?;
    // no folder of the phone to offer: the proxy puts the agent in its own working directory
    let mut new = acp::new_session_params("/", vec![]);
    new["_meta"] = json!({"systemPrompt": {"append": acp::PLAN_RULE}});
    let created = client.request("session/new", new).await.map_err(rpc)?;
    let session = created["sessionId"].as_str().ok_or("智能体没有返回会话")?.to_string();
    let _ = events.send(Ev::Ready { choices: acp::parse_choices(&created) });

    let (done_tx, mut done) = tmpsc::unbounded_channel::<String>();
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                // the app dropped the conversation
                None => break,
                Some(Cmd::Prompt(text)) => {
                    let (client, session, done_tx) = (client.clone(), session.clone(), done_tx.clone());
                    tokio::spawn(async move {
                        let stop = match client.request("session/prompt", acp::prompt_params(&session, &text)).await {
                            Ok(r) => r["stopReason"].as_str().unwrap_or("end_turn").to_string(),
                            Err(e) => format!("error:{e}"),
                        };
                        let _ = done_tx.send(stop);
                    });
                }
                Some(Cmd::Cancel) => client.notify("session/cancel", json!({"sessionId": session})),
                Some(Cmd::Answer { id, option }) => {
                    client.respond(id, Ok(option.map_or_else(acp::permission_cancelled, |o| acp::permission_selected(&o))));
                }
                Some(Cmd::Choose { kind, via, value }) => {
                    let (method, params) = acp::set_choice_request(&session, kind, &via, &value);
                    let client = client.clone();
                    tokio::spawn(async move { let _ = client.request(method, params).await; });
                }
            },
            Some(stop) = done.recv() => {
                let _ = events.send(Ev::Done(stop));
            }
            event = incoming.recv() => match event {
                Some(Incoming::Notification { method, params }) => {
                    if method == "session/update" {
                        if let Some((s, update)) = acp::parse_update(&params) {
                            if s == session {
                                let _ = events.send(Ev::Update(update));
                            }
                        }
                    }
                }
                Some(Incoming::Request { id, method, params }) => {
                    match (method.as_str(), acp::parse_permission(&params)) {
                        ("session/request_permission", Some(request)) if request.session_id == session => {
                            let _ = events.send(Ev::Permission { id, request });
                        }
                        ("session/request_permission", _) => client.respond(id, Ok(acp::permission_cancelled())),
                        // this client offers no files and no terminal
                        _ => client.respond(id, Err(RpcError::method_not_found(&method))),
                    }
                }
                Some(Incoming::Closed) | None => break,
            },
        }
    }
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// One conversation with a platform agent.
struct Conv {
    id: String,
    title: String,
    preset: String,
    name: String,
    agent: String,
    /// The conversation as the items a computer would send (`{"User": ..}`, `{"Agent": ..}`, ...).
    items: Vec<V>,
    cmd: tmpsc::UnboundedSender<Cmd>,
    events: mpsc::Receiver<Ev>,
    ready: bool,
    closed: bool,
    busy: bool,
    started: Option<(Instant, u64)>,
    choices: Choices,
    /// Permission requests waiting for an answer: (request id as shown, id on the wire).
    asked: Vec<(String, V)>,
    /// What was last pointed out to the user for this conversation.
    note: Option<String>,
    /// Efforts already moved off a value that is not allowed (so a refusal is not asked again).
    moved: Vec<String>,
    /// After the agent was switched: the earlier conversation, told to the new agent with the next message.
    carry: Option<String>,
    /// Read back from the phone's storage: no connection yet. The next message opens one, and the new session is told
    /// of the earlier conversation.
    dormant: bool,
}

/// The messages of a conversation as text for another agent to read (the latest part when it is long).
fn transcript(items: &[V]) -> Option<String> {
    let mut out = String::new();
    for i in items {
        if let Some(t) = i["User"].as_str() {
            out.push_str(&format!("User: {t}\n\n"));
        } else if let Some(t) = i["Agent"].as_str() {
            out.push_str(&format!("Assistant: {t}\n\n"));
        }
    }
    let keep: String = out.chars().rev().take(30_000).collect::<Vec<_>>().into_iter().rev().collect();
    (!keep.trim().is_empty()).then(|| keep.trim_end().to_string())
}

impl Conv {
    fn push_update(&mut self, update: Update) {
        let items = &mut self.items;
        match update {
            Update::AgentText(t) => match items.last_mut().and_then(|i| i.get_mut("Agent")) {
                Some(V::String(s)) => s.push_str(&t),
                _ => items.push(json!({"Agent": t})),
            },
            Update::AgentThought(t) => match items.last_mut().and_then(|i| i.get_mut("Thought")) {
                Some(V::String(s)) => s.push_str(&t),
                _ => items.push(json!({"Thought": t})),
            },
            Update::ToolCall(c) => items.push(json!({"Tool": {
                "context": {"purpose": c.context.purpose, "target": c.context.target},
                "id": c.id, "title": c.title, "kind": c.kind,
                "status": if c.status.is_empty() { "pending".to_string() } else { c.status },
                "text": c.text,
            }})),
            Update::ToolCallUpdate { id, title, status, text, context } => {
                let found = items.iter_mut().rev().find_map(|i| i.get_mut("Tool").filter(|t| t["id"] == id.as_str()));
                if let Some(t) = found {
                    if context.purpose.is_some() {
                        t["context"]["purpose"] = json!(context.purpose);
                    }
                    if context.target.is_some() {
                        t["context"]["target"] = json!(context.target);
                    }
                    for (key, value) in [("title", title), ("status", status), ("text", text)] {
                        if let Some(value) = value {
                            t[key] = json!(value);
                        }
                    }
                }
            }
            Update::Plan(rows) => {
                let rows = json!(rows.iter().map(|r| json!({"content": r.content, "status": r.status})).collect::<Vec<_>>());
                // a plan belongs to one turn: the one after the last user message
                let turn = items.iter().rposition(|i| i.get("User").is_some()).map_or(0, |n| n + 1);
                match items[turn..].iter_mut().rev().find(|i| i.get("Plan").is_some()) {
                    Some(slot) => *slot = json!({"Plan": rows}),
                    None => items.push(json!({"Plan": rows})),
                }
            }
            Update::ConfigOptions(c) => self.choices = c,
            Update::CurrentMode(id) => self.choices.set_current(ChoiceKind::Mode, &id),
            Update::UserText(_) | Update::Usage { .. } | Update::Commands(_) | Update::Other(_) => {}
        }
    }

    fn finish_turn(&mut self) {
        if let Some((at, _)) = self.started.take() {
            self.items.push(json!({"Elapsed": at.elapsed().as_secs()}));
        }
        self.busy = false;
    }

    /// Takes in what the worker reported. True when something the screens show changed.
    fn pump(&mut self, allowed_efforts: &[String]) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            changed = true;
            match event {
                Ev::Ready { choices } => {
                    self.ready = true;
                    self.choices = choices;
                }
                Ev::Update(u) => self.push_update(u),
                Ev::Permission { id, request } => {
                    let req = format!("{}-{}", self.id, self.asked.len() + self.items.len());
                    let title = [request.tool.context.purpose.clone().unwrap_or_default(), request.tool.title.clone()]
                        .into_iter()
                        .find(|t| !t.is_empty())
                        .unwrap_or_else(|| "智能体请求执行操作".into());
                    let options: Vec<V> = request.options.iter().map(|o| json!({"id": o.id, "name": o.name, "kind": o.kind})).collect();
                    self.items.push(json!({"Permission": {"req": req, "title": title, "options": options, "answer": null}}));
                    self.asked.push((req, id));
                }
                Ev::Done(stop) => {
                    if let Some(e) = stop.strip_prefix("error:") {
                        self.note = Some(format!("智能体出错 · {e}"));
                    }
                    self.asked.clear();
                    self.finish_turn();
                }
                Ev::Failed(e) => self.note = Some(e),
                Ev::Closed => {
                    self.closed = true;
                    if self.busy && self.note.is_none() {
                        self.note = Some("与智能体的连接已断开，请新建对话".into());
                    }
                    self.finish_turn();
                }
            }
        }
        if changed {
            self.limit_effort(allowed_efforts);
        }
        changed
    }

    /// The effort the agent is on is one the administrator did not allow: move it to the first allowed one, once.
    fn limit_effort(&mut self, allowed: &[String]) {
        let Some(effort) = self.choices.effort.as_ref().filter(|_| !allowed.is_empty() && self.ready && !self.closed) else { return };
        let listed = |o: &acp::ChoiceOption| allowed.iter().any(|a| a.eq_ignore_ascii_case(&o.value) || a.eq_ignore_ascii_case(&o.name));
        // a limit that matches nothing the agent offers would leave nothing to pick: it is ignored
        if !effort.options.iter().any(listed) || effort.options.iter().any(|o| o.value == effort.current && listed(o)) {
            return;
        }
        let Some(first) = effort.options.iter().find(|o| listed(o)) else { return };
        if self.moved.contains(&effort.current) {
            return;
        }
        self.moved.push(effort.current.clone());
        let _ = self.cmd.send(Cmd::Choose { kind: ChoiceKind::Effort, via: effort.via.clone(), value: first.value.clone() });
        self.choices.set_current(ChoiceKind::Effort, &first.value.clone());
    }

    fn operation(&self) -> Option<String> {
        if !self.busy {
            return None;
        }
        self.items
            .iter()
            .rev()
            .take_while(|i| i.get("User").is_none())
            .find_map(|i| i.get("Tool").filter(|t| matches!(t["status"].as_str(), Some("pending" | "in_progress"))))
            .map(|t| {
                let purpose = t["context"]["purpose"].as_str().unwrap_or_default();
                if purpose.is_empty() { t["title"].as_str().unwrap_or("工具调用") } else { purpose }.to_string()
            })
    }

    fn meta(&self, allowed: &[String]) -> V {
        let listed = |value: &str, name: &str| allowed.is_empty() || allowed.iter().any(|a| a.eq_ignore_ascii_case(value) || a.eq_ignore_ascii_case(name));
        let one = |kind: ChoiceKind| {
            let c = self.choices.get(kind)?;
            let mut options: Vec<&acp::ChoiceOption> = c.options.iter().collect();
            if kind == ChoiceKind::Effort && options.iter().any(|o| listed(&o.value, &o.name)) {
                options.retain(|o| listed(&o.value, &o.name));
            }
            Some(json!({
                "current": c.current,
                "config": match &c.via { acp::Via::Config(id) => json!(id), acp::Via::Method => V::Null },
                "options": options.iter().map(|o| json!({"value": o.value, "name": o.name, "description": o.description, "credits": o.credits})).collect::<Vec<_>>(),
            }))
        };
        json!({
            "id": self.id, "title": self.title, "project": V::Null, "agent": self.name, "connection": self.preset,
            "live": self.ready && !self.closed, "busy": self.busy, "connecting": !self.ready && !self.closed && !self.dormant,
            "pending_approvals": self.asked.len(), "run_started_ms": self.started.map(|s| s.1).unwrap_or(0),
            "queued": 0, "operation": self.operation(), "project_id": V::Null, "parent": V::Null,
            "agent_kind": self.agent, "questions": [],
            "choices": {"mode": one(ChoiceKind::Mode), "model": one(ChoiceKind::Model), "effort": one(ChoiceKind::Effort)},
        })
    }
}

/// The conversations with platform agents, and the agents on offer.
#[derive(Default)]
pub struct Hub {
    convs: Vec<Conv>,
    /// Something changed since the conversations were last saved.
    dirty: bool,
    /// A turn ended or a connection closed since: worth saving at once.
    settled: bool,
    pub presets: Vec<Preset>,
    /// The efforts the administrator allows this user (empty: any).
    pub allowed_efforts: Vec<String>,
    next: u64,
}

impl Hub {
    pub fn set_presets(&mut self, list: &V) {
        self.presets = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some(Preset { id: p["id"].as_u64()?.to_string(), name: p["name"].as_str()?.to_string(), agent: p["agent"].as_str().unwrap_or_default().to_string() }))
            .collect();
    }

    pub fn set_efforts(&mut self, list: &V) {
        self.allowed_efforts = list.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    }

    /// The agents as the screens list them (the same shape a computer's agents have).
    pub fn agents(&self) -> V {
        json!(self.presets.iter().map(|p| json!({"id": p.id, "name": p.name, "agent": p.agent})).collect::<Vec<_>>())
    }

    /// Opens a conversation with the agent `preset` (the first one when none is named). Returns its id.
    pub fn open(&mut self, preset: Option<&str>, base: &str, token: &str) -> R<String> {
        let p = match preset {
            Some(id) => self.presets.iter().find(|p| p.id == id),
            None => self.presets.first(),
        }
        .ok_or("没有可用的平台智能体，请联系管理员分配")?
        .clone();
        if self.convs.iter().filter(|c| !c.closed).count() >= 16 {
            return Err("打开的对话太多，请先退出一些".into());
        }
        // the agent the administrator fixed is the proxy's; the name here only labels the conversation
        let link = ProxyLink::new(relay_address(base, &p.id), token).agent(p.agent.clone());
        let (cmd, events) = spawn(link);
        self.next += 1;
        let id = format!("agent-{}-{}", self.next, now_ms());
        self.convs.insert(0, Conv {
            id: id.clone(),
            title: String::new(),
            preset: p.id,
            name: p.name,
            agent: p.agent,
            items: Vec::new(),
            cmd,
            events,
            ready: false,
            closed: false,
            busy: false,
            started: None,
            choices: Choices::default(),
            asked: Vec::new(),
            note: None,
            moved: Vec::new(),
            carry: None,
            dormant: false,
        });
        self.dirty = true;
        Ok(id)
    }

    fn conv(&mut self, id: &str) -> R<&mut Conv> {
        self.convs.iter_mut().find(|c| c.id == id).ok_or_else(|| "对话已不存在".to_string())
    }

    pub fn send(&mut self, id: &str, text: &str, base: &str, token: &str) -> R<()> {
        let text = text.trim();
        if text.is_empty() {
            return Err("请输入内容".into());
        }
        if text.len() > 1024 * 1024 {
            return Err("内容过长".into());
        }
        let presets = self.presets.clone();
        let c = self.conv(id)?;
        if c.closed {
            return Err("与智能体的连接已断开，请新建对话".into());
        }
        if c.busy {
            return Err("上一条还在处理中，请等它完成或先停止".into());
        }
        if c.dormant {
            // an earlier conversation: connect now, and tell the agent what was said
            let p = presets.iter().find(|p| p.id == c.preset).ok_or("这个智能体已不可用，请在上方换一个智能体继续")?;
            let (cmd, events) = spawn(ProxyLink::new(relay_address(base, &p.id), token).agent(p.agent.clone()));
            c.cmd = cmd;
            c.events = events;
            c.dormant = false;
            c.carry = transcript(&c.items);
        }
        if c.title.is_empty() {
            c.title = text.lines().next().unwrap_or_default().chars().take(30).collect();
        }
        c.items.push(json!({"User": text}));
        self.dirty = true;
        let c = self.conv(id)?;
        c.busy = true;
        c.started = Some((Instant::now(), now_ms()));
        c.note = None;
        let prompt = match c.carry.take() {
            Some(history) => format!("Earlier conversation, for context only:\n\n{history}\n\nNew message:\n{text}"),
            None => text.to_string(),
        };
        c.cmd.send(Cmd::Prompt(prompt)).map_err(|_| "连接已断开，请新建对话".to_string())
    }

    /// Moves a conversation that is not working to another of the agents on offer. What was said stays on the screen
    /// and the new agent is told of it with the next message.
    pub fn switch(&mut self, id: &str, preset: &str, base: &str, token: &str) -> R<()> {
        let p = self.presets.iter().find(|p| p.id == preset).ok_or("这个智能体不可用")?.clone();
        let c = self.conv(id)?;
        if c.preset == p.id {
            return Ok(());
        }
        if c.busy {
            return Err("智能体正在工作，请等它完成或先停止".into());
        }
        let link = ProxyLink::new(relay_address(base, &p.id), token).agent(p.agent.clone());
        // the old worker ends when its command channel is dropped
        let (cmd, events) = spawn(link);
        if let Some(history) = transcript(&c.items) {
            c.carry = Some(history);
        }
        c.items.push(json!({"Notice": format!("已切换到 {}", p.name)}));
        c.dormant = false;
        c.cmd = cmd;
        c.events = events;
        c.preset = p.id;
        c.name = p.name;
        c.agent = p.agent;
        c.ready = false;
        c.closed = false;
        c.choices = Choices::default();
        c.asked.clear();
        c.moved.clear();
        c.note = None;
        self.dirty = true;
        Ok(())
    }

    /// Deletes a conversation; its worker ends with it.
    pub fn remove(&mut self, id: &str) -> R<()> {
        let at = self.convs.iter().position(|c| c.id == id).ok_or("对话已不存在")?;
        self.convs.remove(at);
        self.dirty = true;
        Ok(())
    }

    pub fn cancel(&mut self, id: &str) -> R<()> {
        let c = self.conv(id)?;
        c.cmd.send(Cmd::Cancel).map_err(|_| "连接已断开".to_string())
    }

    /// Answers the permission request `req`: the option picked, or none to refuse.
    pub fn answer(&mut self, id: &str, req: &str, option: Option<&str>) -> R<()> {
        let c = self.conv(id)?;
        let at = c.asked.iter().position(|(r, _)| r == req).ok_or("该审批已处理或已失效")?;
        let (_, wire) = c.asked.remove(at);
        let label = match option {
            Some(o) => c
                .items
                .iter()
                .filter_map(|i| i.get("Permission").filter(|p| p["req"] == req))
                .flat_map(|p| p["options"].as_array().cloned().unwrap_or_default())
                .find(|x| x["id"] == o)
                .and_then(|x| x["name"].as_str().map(str::to_string))
                .ok_or("无效的审批选项")?,
            None => "已拒绝".to_string(),
        };
        if let Some(p) = c.items.iter_mut().filter_map(|i| i.get_mut("Permission")).find(|p| p["req"] == req) {
            p["answer"] = json!(label);
        }
        let sent = c.cmd.send(Cmd::Answer { id: wire, option: option.map(str::to_string) }).map_err(|_| "连接已断开".to_string());
        self.dirty = true;
        sent
    }

    pub fn choose(&mut self, id: &str, kind: &str, value: &str) -> R<()> {
        let kind = match kind {
            "mode" => ChoiceKind::Mode,
            "model" => ChoiceKind::Model,
            "effort" => ChoiceKind::Effort,
            _ => return Err("未知选项".into()),
        };
        let c = self.conv(id)?;
        let via = c.choices.get(kind).filter(|ch| ch.options.iter().any(|o| o.value == value)).ok_or("该选项不可用")?.via.clone();
        c.cmd.send(Cmd::Choose { kind, via, value: value.to_string() }).map_err(|_| "连接已断开".to_string())?;
        c.choices.set_current(kind, value);
        Ok(())
    }

    /// Takes in what the workers reported. The ids of the conversations that changed.
    pub fn pump(&mut self) -> Vec<String> {
        let allowed = self.allowed_efforts.clone();
        let was_busy: Vec<bool> = self.convs.iter().map(|c| c.busy).collect();
        let changed: Vec<String> = self.convs.iter_mut().filter_map(|c| c.pump(&allowed).then(|| c.id.clone())).collect();
        if !changed.is_empty() {
            self.dirty = true;
        }
        if self.convs.iter().zip(was_busy).any(|(c, was)| was && !c.busy) {
            self.settled = true;
        }
        changed
    }

    /// True once when the conversations should be written down: at once after a turn ended, else when
    /// `quiet` (nothing was saved for a while) and something changed.
    pub fn should_save(&mut self, quiet: bool) -> bool {
        let now = self.dirty && (self.settled || quiet);
        if now {
            self.dirty = false;
            self.settled = false;
        }
        now
    }

    /// Something changed that is not written down yet.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// The conversations as they are written down: bounded, without the agent's private reasoning.
    pub fn to_json(&self) -> V {
        let convs: Vec<V> = self
            .convs
            .iter()
            .take(50)
            .map(|c| {
                let skip = c.items.len().saturating_sub(400);
                let items: Vec<V> = c
                    .items
                    .iter()
                    .skip(skip)
                    .filter(|i| i.get("Thought").is_none())
                    .map(|i| {
                        let mut i = i.clone();
                        if let Some(text) = i.get_mut("Tool").and_then(|t| t.get_mut("text")) {
                            if let Some(t) = text.as_str().filter(|t| t.len() > 16000) {
                                *text = json!(&t[..t.floor_char_boundary(16000)]);
                            }
                        }
                        i
                    })
                    .collect();
                json!({"id": c.id, "title": c.title, "preset": c.preset, "name": c.name, "agent": c.agent, "items": items})
            })
            .collect();
        json!({"v": 1, "convs": convs})
    }

    /// Takes the written conversations back, each without a connection. Ones already here stay as they are.
    pub fn restore(&mut self, saved: &V) {
        for c in saved["convs"].as_array().into_iter().flatten() {
            let id = c["id"].as_str().unwrap_or_default();
            if id.is_empty() || self.convs.iter().any(|k| k.id == id) {
                continue;
            }
            // no worker: its channels end at once; the next message opens a connection
            let (cmd, _) = tmpsc::unbounded_channel();
            let (_, events) = mpsc::channel();
            self.convs.push(Conv {
                id: id.to_string(),
                title: c["title"].as_str().unwrap_or_default().to_string(),
                preset: c["preset"].as_str().unwrap_or_default().to_string(),
                name: c["name"].as_str().unwrap_or_default().to_string(),
                agent: c["agent"].as_str().unwrap_or_default().to_string(),
                items: c["items"].as_array().cloned().unwrap_or_default(),
                cmd,
                events,
                ready: false,
                closed: false,
                busy: false,
                started: None,
                choices: Choices::default(),
                asked: Vec::new(),
                note: None,
                moved: Vec::new(),
                carry: None,
                dormant: true,
            });
        }
    }

    pub fn items(&self, id: &str) -> Option<&Vec<V>> {
        self.convs.iter().find(|c| c.id == id).map(|c| &c.items)
    }

    /// A note for the user about this conversation, once.
    pub fn take_note(&mut self, id: &str) -> Option<String> {
        self.convs.iter_mut().find(|c| c.id == id).and_then(|c| c.note.take())
    }

    pub fn threads(&self) -> V {
        json!(self.convs.iter().map(|c| c.meta(&self.allowed_efforts)).collect::<Vec<_>>())
    }

    /// Closes every conversation (the workers end when their command channels are dropped).
    pub fn clear(&mut self) {
        self.convs.clear();
        self.dirty = false;
        self.settled = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv() -> Conv {
        let (cmd, _rx) = tmpsc::unbounded_channel();
        let (_tx, events) = mpsc::channel();
        Conv {
            id: "a".into(), title: String::new(), preset: "1".into(), name: "X".into(), agent: String::new(), items: vec![], cmd, events, ready: true, closed: false,
            busy: false, started: None, choices: Choices::default(), asked: vec![], note: None, moved: vec![], carry: None, dormant: false,
        }
    }

    #[test]
    fn replies_and_tools_merge_like_the_computers() {
        let mut c = conv();
        c.items.push(json!({"User": "hi"}));
        c.push_update(Update::AgentText("Hel".into()));
        c.push_update(Update::AgentText("lo".into()));
        assert_eq!(c.items.last().unwrap(), &json!({"Agent": "Hello"}));
        c.push_update(Update::ToolCall(acp::ToolCall { id: "t1".into(), title: "ls".into(), kind: "execute".into(), ..Default::default() }));
        assert_eq!(c.items.last().unwrap()["Tool"]["status"], "pending");
        c.push_update(Update::ToolCallUpdate { id: "t1".into(), title: None, status: Some("completed".into()), text: Some("a b".into()), context: Default::default() });
        assert_eq!(c.items.last().unwrap()["Tool"]["status"], "completed");
        assert_eq!(c.items.last().unwrap()["Tool"]["text"], "a b");
        assert_eq!(c.items.last().unwrap()["Tool"]["title"], "ls", "what the update leaves out stays");
        // a plan is one per turn
        let plan = |s: &str| Update::Plan(vec![acp::PlanEntry { content: "x".into(), status: s.into() }]);
        c.push_update(plan("pending"));
        c.push_update(plan("completed"));
        assert_eq!(c.items.iter().filter(|i| i.get("Plan").is_some()).count(), 1);
        assert_eq!(c.items.last().unwrap()["Plan"][0]["status"], "completed");
        c.items.push(json!({"User": "again"}));
        c.push_update(plan("pending"));
        assert_eq!(c.items.iter().filter(|i| i.get("Plan").is_some()).count(), 2, "the next turn has its own plan");
    }

    #[test]
    fn the_relay_address_and_the_notes_for_refusals() {
        assert_eq!(relay_address("https://v9code.v8.hk", "12"), "wss://v9code.v8.hk/ws/preset/12");
        assert_eq!(relay_address("http://127.0.0.1:8780/", "3"), "ws://127.0.0.1:8780/ws/preset/3");
        assert!(connect_note("the proxy rejected the access token (401)").contains("重新登录"));
        assert!(connect_note("the proxy answered HTTP 404").contains("不可用"));
        assert!(connect_note("the proxy has no free session slot (503)").contains("忙"));
    }

    #[test]
    fn effort_is_moved_to_an_allowed_one_once_and_a_useless_limit_is_ignored() {
        let mut c = conv();
        let (tx, mut rx) = tmpsc::unbounded_channel();
        c.cmd = tx;
        c.choices = acp::parse_choices(&json!({"configOptions": [{"id": "effort", "category": "thought_level", "currentValue": "high",
            "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]}]}));
        c.limit_effort(&["nothing".into()]);
        assert!(rx.try_recv().is_err(), "a limit that matches nothing is ignored");
        c.limit_effort(&["Low".into(), "medium".into()]);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Choose { value, .. }) if value == "low"));
        c.choices.set_current(ChoiceKind::Effort, "high");
        c.limit_effort(&["Low".into(), "medium".into()]);
        assert!(rx.try_recv().is_err(), "not asked again for the same value");
        let meta = c.meta(&["low".into(), "medium".into()]);
        assert_eq!(meta["choices"]["effort"]["options"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_permission_is_answered_once_and_marked_in_the_conversation() {
        let mut hub = Hub::default();
        let mut c = conv();
        let (tx, mut rx) = tmpsc::unbounded_channel();
        c.cmd = tx;
        c.items.push(json!({"Permission": {"req": "r1", "title": "run ls", "options": [{"id": "ok", "name": "Allow", "kind": "allow_once"}], "answer": null}}));
        c.asked.push(("r1".into(), json!(7)));
        hub.convs.push(c);
        assert!(hub.answer("a", "r1", Some("nope")).is_err(), "an option the request did not offer");
        hub.convs[0].asked.push(("r1".into(), json!(7)));
        hub.convs[0].asked.truncate(1);
        assert!(hub.answer("a", "r1", Some("ok")).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer { option: Some(o), .. }) if o == "ok"));
        assert_eq!(hub.items("a").unwrap()[0]["Permission"]["answer"], "Allow");
        assert!(hub.answer("a", "r1", Some("ok")).is_err(), "already answered");
    }

    /// A proxy that speaks just enough ACP: it answers the handshake, then for a prompt it streams a reply, asks for
    /// permission, and ends the turn when the answer comes. It reports the query string it was opened with.
    fn fake_proxy() -> (u16, mpsc::Receiver<String>) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{handshake::server::{Request, Response}, Message};
        let (port_tx, port_rx) = mpsc::channel();
        let (seen_tx, seen_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                port_tx.send(listener.local_addr().unwrap().port()).unwrap();
                let (sock, _) = listener.accept().await.unwrap();
                let cb = |req: &Request, resp: Response| {
                    let _ = seen_tx.send(format!("{}?{}", req.uri().path(), req.uri().query().unwrap_or("")));
                    Ok(resp)
                };
                let mut ws = tokio_tungstenite::accept_hdr_async(sock, cb).await.unwrap();
                let mut prompt_id = V::Null;
                while let Some(Ok(Message::Text(t))) = ws.next().await {
                    let m: V = serde_json::from_str(&t).unwrap();
                    let send = |v: V| Message::text(v.to_string());
                    match m["method"].as_str() {
                        Some("initialize") => ws.send(send(json!({"jsonrpc":"2.0","id":m["id"],"result":{"protocolVersion":1}}))).await.unwrap(),
                        Some("session/new") => ws.send(send(json!({"jsonrpc":"2.0","id":m["id"],"result":{"sessionId":"s1","configOptions":[
                            {"id":"effort","category":"thought_level","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]}}))).await.unwrap(),
                        Some("session/prompt") => {
                            prompt_id = m["id"].clone();
                            let _ = seen_tx.send(format!("prompt:{}", m["params"]["prompt"][0]["text"].as_str().unwrap_or_default()));
                            let update = |u: V| send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":u}}));
                            ws.send(update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"你好"}}))).await.unwrap();
                            ws.send(send(json!({"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{"sessionId":"s1",
                                "toolCall":{"toolCallId":"t1","title":"ls /","kind":"execute","status":"pending"},
                                "options":[{"optionId":"allow","name":"允许","kind":"allow_once"},{"optionId":"deny","name":"拒绝","kind":"reject_once"}]}}))).await.unwrap();
                        }
                        // the answer to the permission request
                        None if m["id"] == 900 => {
                            assert_eq!(m["result"]["outcome"]["optionId"], "allow");
                            ws.send(send(json!({"jsonrpc":"2.0","id":prompt_id,"result":{"stopReason":"end_turn"}}))).await.unwrap();
                        }
                        Some("session/set_config_option") => {
                            ws.send(send(json!({"jsonrpc":"2.0","id":m["id"],"result":{}}))).await.unwrap();
                        }
                        _ => {}
                    }
                }
            });
        });
        (port_rx.recv().unwrap(), seen_rx)
    }

    fn wait(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
        for _ in 0..200 {
            hub.pump();
            if done(hub) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn a_conversation_runs_over_the_platforms_relay_from_the_question_to_the_end_of_the_turn() {
        let (port, seen) = fake_proxy();
        let mut hub = Hub::default();
        hub.set_presets(&json!([{"id": 12, "name": "公共代理", "agent": "Claude"}]));
        hub.set_efforts(&json!(["low"]));
        let id = hub.open(None, &format!("http://127.0.0.1:{port}"), "v9p_user").unwrap();
        // the phone's own platform token goes to the relay, and the agent the administrator fixed is asked for
        let query = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(query.starts_with("/ws/preset/12/?token=v9p_user") && query.contains("agent=Claude"), "{query}");
        wait(&mut hub, "the session", |h| h.threads()[0]["live"] == true);
        // the effort the agent starts on is not allowed: it is moved
        wait(&mut hub, "the effort to change", |h| h.threads()[0]["choices"]["effort"]["current"] == "low");

        hub.send(&id, "  列出文件  ", &format!("http://127.0.0.1:{port}"), "v9p_user").unwrap();
        assert!(hub.send(&id, "again", &format!("http://127.0.0.1:{port}"), "v9p_user").is_err(), "one turn at a time");
        assert_eq!(hub.threads()[0]["title"], "列出文件");
        wait(&mut hub, "the permission request", |h| h.threads()[0]["pending_approvals"] == 1);
        let items = hub.items(&id).unwrap().clone();
        assert_eq!(items[0], json!({"User": "列出文件"}));
        assert_eq!(items[1], json!({"Agent": "你好"}));
        let perm = &items[2]["Permission"];
        assert_eq!(perm["title"], "ls /");
        assert_eq!(hub.threads()[0]["busy"], true);

        let req = perm["req"].as_str().unwrap().to_string();
        hub.answer(&id, &req, Some("allow")).unwrap();
        wait(&mut hub, "the end of the turn", |h| h.threads()[0]["busy"] == false);
        let items = hub.items(&id).unwrap();
        assert_eq!(items[2]["Permission"]["answer"], "允许");
        assert!(items.last().unwrap().get("Elapsed").is_some(), "the turn ends with its time");
        assert_eq!(hub.threads()[0]["pending_approvals"], 0);
    }

    #[test]
    fn a_refused_connection_says_why_and_the_conversation_closes() {
        // nothing listens on this port
        let mut hub = Hub::default();
        hub.set_presets(&json!([{"id": 1, "name": "X", "agent": ""}]));
        let id = hub.open(Some("1"), "http://127.0.0.1:1", "v9p_user").unwrap();
        wait(&mut hub, "the failure", |h| h.convs[0].closed);
        assert!(hub.take_note(&id).unwrap().contains("连接智能体失败"));
        assert!(hub.send(&id, "hi", "http://127.0.0.1:1", "t").is_err(), "a closed conversation takes no more");
        assert!(hub.open(Some("99"), "http://x", "t").is_err(), "an agent that was not given");
    }

    /// What the screens read, through the same operations they send: open, send, the approval banner, answer, the end.
    #[test]
    fn the_screens_see_a_conversation_through_the_view_the_way_they_see_a_computers() {
        let (port, _seen) = fake_proxy();
        let mut app = crate::App::default();
        app.view["mode"] = json!("agent");
        app.agent.set_presets(&json!([{"id": 12, "name": "公共代理", "agent": "Claude"}]));
        let id = app.agent.open(None, &format!("http://127.0.0.1:{port}"), "v9p_user").unwrap();
        app.view["host"] = json!("agent");
        app.agent_op("watch", &json!({"id": id})).unwrap();
        assert_eq!(app.view["thread"], id.as_str());
        let tick = |app: &mut crate::App| {
            app.pump_agents().unwrap();
            app.sync_approval();
            std::thread::sleep(Duration::from_millis(25));
        };
        for _ in 0..200 {
            tick(&mut app);
            if app.view["threads"][0]["live"] == true {
                break;
            }
        }
        assert_eq!(app.view["threads"][0]["agent"], "公共代理");

        app.agent_op("send", &json!({"thread": id, "text": "列出文件"})).unwrap();
        assert_eq!(app.view["sent"], "列出文件");
        assert!(app.agent_op("send", &json!({"thread": "other", "text": "x"})).is_err(), "a send for another thread is refused");
        for _ in 0..200 {
            tick(&mut app);
            if !app.view["approval"].is_null() {
                break;
            }
        }
        let roles: Vec<&str> = app.view["items"].as_array().unwrap().iter().map(|r| r["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["User", "Agent", "审批"]);
        assert_eq!(app.view["activity"], "等待你的确认");
        assert!(app.view["run"]["start"].as_u64().unwrap() > 0, "the run bar has its start");
        let approval = app.view["approval"].clone();
        assert_eq!(approval["title"], "ls /");
        // a stale or wrong answer is refused
        assert!(app.agent_op("answer", &json!({"thread": id, "req": "nope", "title": "ls /", "option": "allow"})).is_err());
        assert!(app.agent_op("answer", &json!({"thread": id, "req": approval["req"], "title": "ls /", "option": "not-offered"})).is_err());
        app.agent_op("answer", &json!({"thread": id, "req": approval["req"], "title": "ls /", "option": "allow"})).unwrap();
        assert!(app.view["approval"].is_null());
        for _ in 0..200 {
            tick(&mut app);
            if app.view["run"].is_null() && app.view["items"].as_array().unwrap().last().unwrap()["role"] == "Elapsed" {
                break;
            }
        }
        assert_eq!(app.view["items"].as_array().unwrap().last().unwrap()["role"], "Elapsed");
        assert_eq!(app.view["threads"][0]["busy"], false);
        assert_eq!(app.view["activity"], "");

        // what a computer does and an agent cannot
        for op in ["media", "voice", "dictate", "switch_agent", "connect"] {
            assert!(app.agent_op(op, &json!({"thread": id})).is_err(), "{op}");
        }
        app.agent_op("back", &json!({})).unwrap();
        assert!(app.view["thread"].is_null());
    }

    #[test]
    fn switching_the_agent_keeps_what_was_said_and_tells_the_new_agent_of_it() {
        let (port_a, seen_a) = fake_proxy();
        let (port_b, seen_b) = fake_proxy();
        let (base_a, base_b) = (format!("http://127.0.0.1:{port_a}"), format!("http://127.0.0.1:{port_b}"));
        let mut hub = Hub::default();
        hub.set_presets(&json!([{"id": 1, "name": "Codex", "agent": "Codex"}, {"id": 2, "name": "Claude", "agent": "Claude"}]));
        let id = hub.open(Some("1"), &base_a, "v9p_user").unwrap();
        seen_a.recv_timeout(Duration::from_secs(5)).unwrap();
        wait(&mut hub, "the session", |h| h.threads()[0]["live"] == true);
        hub.send(&id, "第一个问题", &base_a, "v9p_user").unwrap();
        assert!(hub.switch(&id, "2", &base_b, "v9p_user").is_err(), "not while the agent works");
        wait(&mut hub, "the permission request", |h| h.threads()[0]["pending_approvals"] == 1);
        let req = hub.items(&id).unwrap()[2]["Permission"]["req"].as_str().unwrap().to_string();
        hub.answer(&id, &req, Some("allow")).unwrap();
        wait(&mut hub, "the end of the turn", |h| h.threads()[0]["busy"] == false);

        assert!(hub.switch(&id, "99", "http://x", "t").is_err(), "an agent that is not on offer");
        hub.switch(&id, "2", &base_b, "v9p_user").unwrap();
        let meta = &hub.threads()[0];
        assert_eq!((meta["connection"].as_str(), meta["agent"].as_str(), meta["live"].as_bool()), (Some("2"), Some("Claude"), Some(false)));
        assert!(hub.items(&id).unwrap().last().unwrap()["Notice"].as_str().unwrap().contains("Claude"));
        assert!(hub.items(&id).unwrap().iter().any(|i| i["User"] == "第一个问题"), "what was said stays");
        // the new connection asks for the agent that was switched to
        let query = seen_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(query.starts_with("/ws/preset/2/?token=v9p_user") && query.contains("agent=Claude"), "{query}");
        wait(&mut hub, "the new session", |h| h.threads()[0]["live"] == true);

        hub.send(&id, "第二个问题", &base_b, "v9p_user").unwrap();
        let told = seen_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(told.starts_with("prompt:Earlier conversation, for context only:"), "{told}");
        assert!(told.contains("User: 第一个问题") && told.contains("Assistant: 你好") && told.ends_with("New message:\n第二个问题"), "{told}");
        // the screen shows only what the user typed
        assert!(hub.items(&id).unwrap().iter().any(|i| i["User"] == "第二个问题"));
    }

    #[test]
    fn a_conversation_can_be_deleted_and_its_worker_ends() {
        let mut hub = Hub::default();
        hub.set_presets(&json!([{"id": 1, "name": "X", "agent": ""}]));
        let a = hub.open(Some("1"), "http://127.0.0.1:1", "t").unwrap();
        let b = hub.open(Some("1"), "http://127.0.0.1:1", "t").unwrap();
        assert_eq!(hub.threads().as_array().unwrap().len(), 2);
        hub.remove(&a).unwrap();
        let left: Vec<String> = hub.threads().as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(left, [b]);
        assert!(hub.remove(&a).is_err(), "already gone");
        assert!(hub.items(&a).is_none());
    }

    #[test]
    fn deleting_a_computers_thread_needs_a_host_that_can_and_a_link() {
        let mut app = crate::App::default();
        app.view["threads"] = json!([{"id": "t1"}]);
        let note = |app: &mut crate::App, v: V| app.act(v).unwrap_err();
        assert_eq!(note(&mut app, json!({"op": "delete_thread", "id": "gone"})), "会话已不存在");
        app.view["hostVersion"] = json!(3);
        assert!(note(&mut app, json!({"op": "delete_thread", "id": "t1"})).contains("升级电脑端"));
        app.view["hostVersion"] = json!(12);
        assert_eq!(note(&mut app, json!({"op": "delete_thread", "id": "t1"})), "请先连接电脑");
        assert_eq!(app.view["threads"].as_array().unwrap().len(), 1, "nothing is dropped when it was not asked for");
    }

    #[test]
    fn conversations_are_written_down_read_back_and_the_next_message_reconnects() {
        let (port_a, seen_a) = fake_proxy();
        let base_a = format!("http://127.0.0.1:{port_a}");
        let mut hub = Hub::default();
        hub.set_presets(&json!([{"id": 12, "name": "公共代理", "agent": "Claude"}]));
        let id = hub.open(None, &base_a, "v9p_user").unwrap();
        seen_a.recv_timeout(Duration::from_secs(5)).unwrap();
        wait(&mut hub, "the session", |h| h.threads()[0]["live"] == true);
        hub.send(&id, "列出文件", &base_a, "v9p_user").unwrap();
        wait(&mut hub, "the permission request", |h| h.threads()[0]["pending_approvals"] == 1);
        let req = hub.items(&id).unwrap()[2]["Permission"]["req"].as_str().unwrap().to_string();
        hub.answer(&id, &req, Some("allow")).unwrap();
        wait(&mut hub, "the end of the turn", |h| h.threads()[0]["busy"] == false);
        // a turn that ended is worth saving at once; a plain change waits until things are quiet
        assert!(hub.should_save(false), "a turn ended");
        assert!(!hub.should_save(true), "nothing changed since");
        hub.mark_dirty();
        assert!(!hub.should_save(false) && hub.should_save(true));

        // what is written is bounded, and keeps no reasoning
        hub.convs[0].items.push(json!({"Thought": "private"}));
        hub.convs[0].items.push(json!({"Tool": {"id": "x", "title": "cat", "kind": "execute", "status": "completed", "text": "a".repeat(40_000)}}));
        let written = hub.to_json();
        let text = written.to_string();
        assert!(!text.contains("private"));
        assert!(text.len() < 20_000 + 2_000, "a long tool output is cut: {}", text.len());

        // the app was closed and opened again: a new hub reads it back
        let mut again = Hub::default();
        again.set_presets(&json!([{"id": 12, "name": "公共代理", "agent": "Claude"}]));
        again.restore(&serde_json::from_str::<V>(&text).unwrap());
        again.restore(&written);
        assert_eq!(again.threads().as_array().unwrap().len(), 1, "a conversation already there is not read twice");
        let meta = &again.threads()[0];
        assert_eq!((meta["id"].as_str(), meta["title"].as_str(), meta["agent"].as_str()), (Some(id.as_str()), Some("列出文件"), Some("公共代理")));
        assert_eq!((meta["live"].as_bool(), meta["busy"].as_bool(), meta["connecting"].as_bool()), (Some(false), Some(false), Some(false)));
        assert!(again.items(&id).unwrap().iter().any(|i| i["Agent"] == "你好"), "the conversation is there");
        assert!(again.items(&id).unwrap().iter().any(|i| i["Permission"]["answer"] == "允许"));

        // the next message opens a connection and tells the agent what was said
        let (port_b, seen_b) = fake_proxy();
        let base_b = format!("http://127.0.0.1:{port_b}");
        again.send(&id, "继续", &base_b, "v9p_user").unwrap();
        let query = seen_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(query.starts_with("/ws/preset/12/?token=v9p_user") && query.contains("agent=Claude"), "{query}");
        let told = seen_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(told.contains("User: 列出文件") && told.contains("Assistant: 你好") && told.ends_with("New message:\n继续"), "{told}");

        // an agent that is no longer given: the conversation stays, and the user is told what to do
        let mut gone = Hub::default();
        gone.restore(&written);
        let err = gone.send(&id, "继续", "http://127.0.0.1:1", "t").unwrap_err();
        assert!(err.contains("已不可用"), "{err}");
        assert!(gone.items(&id).is_some());
    }

    /// Through the file: written by one run of the app, read by the next.
    #[test]
    fn the_app_keeps_each_users_conversations_in_a_file_of_their_own() {
        let dir = std::env::temp_dir().join(format!("v9m-test-{}", now_ms()));
        let mut first = crate::App::default();
        first.dir = dir.to_string_lossy().into_owned();
        first.user_id = "7".into();
        first.view["mode"] = json!("agent");
        first.agent.set_presets(&json!([{"id": 3, "name": "X", "agent": ""}]));
        let id = first.agent.open(None, "http://127.0.0.1:1", "t").unwrap();
        first.agent.convs[0].items.push(json!({"User": "你好"}));
        first.agent.convs[0].title = "你好".into();
        // an app that does not know a folder keeps nothing; one that does, writes when asked
        first.save_agents(true);
        let file = dir.join("agent-chats-7.json");
        assert!(file.is_file(), "{file:?}");
        assert!(!dir.join("agent-chats-7.tmp").exists(), "no half-written file is left");

        // the next run, the same user
        let mut next = crate::App::default();
        next.dir = first.dir.clone();
        next.user_id = "7".into();
        next.load_agents();
        let meta = &next.agent.threads()[0];
        assert_eq!((meta["id"].as_str(), meta["title"].as_str()), (Some(id.as_str()), Some("你好")));
        // another user finds nothing, and an id that is not a number is not made into a path
        let mut other = crate::App::default();
        other.dir = first.dir.clone();
        other.user_id = "8".into();
        other.load_agents();
        assert_eq!(other.agent.threads().as_array().unwrap().len(), 0);
        other.user_id = "../../x".into();
        assert!(other.agents_file().is_none());
        // in the other mode nothing is written over what is kept
        let mut computer = crate::App::default();
        computer.dir = first.dir.clone();
        computer.user_id = "7".into();
        computer.save_agents(true);
        assert!(std::fs::read_to_string(&file).unwrap().contains("你好"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

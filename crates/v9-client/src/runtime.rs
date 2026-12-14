//! The side of the client that talks to proxies. It owns a tokio runtime; the UI sends
//! [`Cmd`]s and drains [`Out`]s each frame, so no UI code ever awaits.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc as tmpsc;
use v9_core::acp::{self, Update};
use v9_core::client::{AcpClient, Incoming};
use v9_core::link::ProxyLink;
use v9_core::rpc::RpcError;
use v9_core::transport::connect_ws;

use base64::Engine as _;
use crate::diffview::parse_patch;
use crate::model::{CheckpointRow, DiffState, Event, FileRow, OptionRow};

#[derive(Debug)]
pub enum Cmd {
    /// Connects, opens an ACP session and optionally sends the first prompt.
    /// `resume` is the ACP session id of an earlier run of this thread, if there is one.
    Open { thread: String, link: ProxyLink, cwd: String, prompt: Option<String>, resume: Option<String> },
    Prompt { thread: String, text: String },
    Cancel { thread: String },
    /// `None` declines (cancels) the request.
    Answer { thread: String, req: String, option: Option<String> },
    Close { thread: String },
    /// Refreshes the checkpoint list.
    Checkpoints { thread: String },
    CreateCheckpoint { thread: String, label: String },
    /// `from`/`to` are checkpoint ids; `None` means HEAD / the working tree.
    Diff { thread: String, from: Option<String>, to: Option<String> },
    Restore { thread: String, checkpoint: String },
    TermOpen { thread: String, cols: u16, rows: u16 },
    TermInput { thread: String, id: String, data: Vec<u8> },
    TermResize { thread: String, id: String, cols: u16, rows: u16 },
    TermClose { thread: String, id: String },
    /// Connects, initializes and reports who answered, without opening a session.
    Probe { connection: String, link: ProxyLink },
    /// Lists the folders of `path` (empty: the home directory) on the proxy's machine. The first
    /// call for a `browser` id opens a connection that later calls reuse, until `BrowseClose`.
    Browse { browser: String, link: ProxyLink, path: String, hidden: bool },
    BrowseClose { browser: String },
    /// Changes the permission mode or the model of the session.
    SetChoice { thread: String, kind: acp::ChoiceKind, via: acp::Via, value: String },
}

#[derive(Debug)]
pub enum Out {
    Event(Event),
    Probe { connection: String, result: Result<String, String> },
    Dir { browser: String, result: Result<DirListing, String> },
}

/// One folder on the proxy's machine, as `_v9/fs/list` describes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DirListing {
    pub path: String,
    pub parent: Option<String>,
    pub home: String,
    pub dirs: Vec<String>,
}

enum ThreadCmd {
    Ext(Cmd),
    Prompt(String),
    Cancel,
    Answer(String, Option<String>),
}

pub struct Backend {
    cmds: tmpsc::UnboundedSender<Cmd>,
    pub out: mpsc::Receiver<Out>,
    _runtime: tokio::runtime::Runtime,
}

impl Backend {
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>) -> Backend {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
        let (cmds, rx) = tmpsc::unbounded_channel();
        let (out_tx, out) = mpsc::channel();
        runtime.spawn(dispatch(rx, Emit { tx: out_tx, repaint }));
        Backend { cmds, out, _runtime: runtime }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }
}

#[derive(Clone)]
struct Emit {
    tx: mpsc::Sender<Out>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Emit {
    fn out(&self, o: Out) {
        let _ = self.tx.send(o);
        (self.repaint)();
    }
    fn event(&self, e: Event) {
        self.out(Out::Event(e));
    }
}

async fn dispatch(mut rx: tmpsc::UnboundedReceiver<Cmd>, emit: Emit) {
    let mut threads: HashMap<String, tmpsc::UnboundedSender<ThreadCmd>> = HashMap::new();
    let mut browsers: HashMap<String, tmpsc::UnboundedSender<(String, bool)>> = HashMap::new();
    while let Some(cmd) = rx.recv().await {
        threads.retain(|_, t| !t.is_closed());
        match cmd {
            Cmd::Open { thread, link, cwd, prompt, resume } => {
                let (tx, trx) = tmpsc::unbounded_channel();
                threads.insert(thread.clone(), tx);
                tokio::spawn(run_thread(thread, link, cwd, prompt, resume, trx, emit.clone()));
            }
            Cmd::Prompt { thread, text } => forward(&threads, &thread, ThreadCmd::Prompt(text), &emit),
            Cmd::Cancel { thread } => forward(&threads, &thread, ThreadCmd::Cancel, &emit),
            Cmd::Answer { thread, req, option } => forward(&threads, &thread, ThreadCmd::Answer(req, option), &emit),
            Cmd::Checkpoints { ref thread }
            | Cmd::CreateCheckpoint { ref thread, .. }
            | Cmd::Diff { ref thread, .. }
            | Cmd::Restore { ref thread, .. }
            | Cmd::TermOpen { ref thread, .. }
            | Cmd::TermInput { ref thread, .. }
            | Cmd::TermResize { ref thread, .. }
            | Cmd::SetChoice { ref thread, .. }
            | Cmd::TermClose { ref thread, .. } => {
                let thread = thread.clone();
                forward(&threads, &thread, ThreadCmd::Ext(cmd), &emit)
            }
            Cmd::Close { thread } => {
                threads.remove(&thread);
            }
            Cmd::Browse { browser, link, path, hidden } => {
                browsers.retain(|_, b| !b.is_closed());
                if let Some(b) = browsers.get(&browser) {
                    let _ = b.send((path, hidden));
                    continue;
                }
                let (tx, rx) = tmpsc::unbounded_channel();
                let _ = tx.send((path, hidden));
                browsers.insert(browser.clone(), tx);
                tokio::spawn(run_browser(browser, link, rx, emit.clone()));
            }
            Cmd::BrowseClose { browser } => {
                browsers.remove(&browser);
            }
            Cmd::Probe { connection, link } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = probe(&link).await;
                    emit.out(Out::Probe { connection, result });
                });
            }
        }
    }
}

/// Proxies from before folder listing existed answer `_v9/fs/list` with "unknown session" (they
/// treat every `_v9/*` request as a session one) or "method not found". Say what that means.
pub const BROWSE_UNSUPPORTED: &str = "This proxy is too old to list folders. Type the folder path instead, or update the proxy.";

fn browse_error(e: RpcError) -> String {
    if e.message == "unknown session" || e.message.starts_with("method not found") {
        BROWSE_UNSUPPORTED.to_string()
    } else {
        e.message
    }
}

/// One connection that answers folder listings for the folder picker, until its sender is dropped.
async fn run_browser(browser: String, link: ProxyLink, mut paths: tmpsc::UnboundedReceiver<(String, bool)>, emit: Emit) {
    let (client, _incoming) = match connect_ws(&link).await {
        Ok(ws) => AcpClient::new(ws),
        Err(e) => return emit.out(Out::Dir { browser, result: Err(e) }),
    };
    // the receiver stays alive for as long as the connection is used
    while let Some((path, hidden)) = paths.recv().await {
        let params = if path.trim().is_empty() { json!({"hidden": hidden}) } else { json!({"path": path, "hidden": hidden}) };
        let result = client.request("_v9/fs/list", params).await.map_err(browse_error).map(|r| DirListing {
            path: r["path"].as_str().unwrap_or("").into(),
            parent: r["parent"].as_str().map(String::from),
            home: r["home"].as_str().unwrap_or("").into(),
            dirs: r["dirs"].as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(String::from)).collect()).unwrap_or_default(),
        });
        emit.out(Out::Dir { browser: browser.clone(), result });
    }
}

fn forward(threads: &HashMap<String, tmpsc::UnboundedSender<ThreadCmd>>, thread: &str, cmd: ThreadCmd, emit: &Emit) {
    if threads.get(thread).is_none_or(|t| t.send(cmd).is_err()) {
        emit.event(Event::Done { thread: thread.into(), result: Err("Not connected.".into()) });
    }
}

async fn probe(link: &ProxyLink) -> Result<String, String> {
    let (client, _incoming) = AcpClient::new(connect_ws(link).await?);
    let init = client.request("initialize", acp::initialize_params("v9-client", env!("CARGO_PKG_VERSION"))).await.map_err(|e| e.to_string())?;
    let info = &init["agentInfo"];
    let name = info["title"].as_str().or(info["name"].as_str()).unwrap_or("agent");
    Ok(match info["version"].as_str() {
        Some(v) => format!("{name} {v}"),
        None => name.to_string(),
    })
}

/// How an earlier session can be taken up again, given what the agent advertised.
#[derive(Debug, PartialEq)]
enum Restore {
    /// `session/resume`: continues without replaying the history.
    Resume,
    /// `session/load`: replays the whole history as updates, which we already have.
    Load,
}

fn restore_method(init: &Value) -> Option<Restore> {
    let caps = &init["agentCapabilities"];
    if !caps["sessionCapabilities"]["resume"].is_null() {
        Some(Restore::Resume)
    } else if caps["loadSession"] == json!(true) {
        Some(Restore::Load)
    } else {
        None
    }
}

/// Returns the session id and whether an earlier session came back (`None`: none was tried).
type Opened = (AcpClient, tmpsc::UnboundedReceiver<Incoming>, String, Option<bool>, acp::Choices);

async fn open_session(link: &ProxyLink, cwd: &str, resume: Option<&str>) -> Result<Opened, String> {
    let (client, mut incoming) = AcpClient::new(connect_ws(link).await?);
    let rpc = |e: RpcError| e.to_string();
    let init = client.request("initialize", acp::initialize_params("v9-client", env!("CARGO_PKG_VERSION"))).await.map_err(rpc)?;
    let mut tried = None;
    if let (Some(old), Some(how)) = (resume, restore_method(&init)) {
        let method = if how == Restore::Resume { "session/resume" } else { "session/load" };
        let params = acp::new_session_params(cwd, vec![]);
        let params = json!({"sessionId": old, "cwd": params["cwd"], "mcpServers": params["mcpServers"]});
        if let Ok(result) = client.request(method, params).await {
            // a load streams the old conversation before it answers; this thread already shows it
            while let Ok(Incoming::Notification { .. }) = incoming.try_recv() {}
            return Ok((client, incoming, old.to_string(), Some(true), acp::parse_choices(&result)));
        }
        tried = Some(false);
    } else if resume.is_some() {
        tried = Some(false);
    }
    let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.map_err(rpc)?;
    let id = s["sessionId"].as_str().ok_or("the agent returned no session id")?.to_string();
    Ok((client, incoming, id, tried, acp::parse_choices(&s)))
}

async fn run_thread(thread: String, link: ProxyLink, cwd: String, first: Option<String>, resume: Option<String>, mut cmds: tmpsc::UnboundedReceiver<ThreadCmd>, emit: Emit) {
    let (client, mut incoming, session, restored, choices) = match open_session(&link, &cwd, resume.as_deref()).await {
        Ok(v) => v,
        Err(error) => return emit.event(Event::OpenFailed { thread, error }),
    };
    emit.event(Event::Opened { thread: thread.clone(), session: session.clone(), restored });
    if !choices.is_empty() {
        emit.event(Event::Choices { thread: thread.clone(), choices });
    }
    let mut asking: HashMap<String, Value> = HashMap::new();
    // A turn's result goes through this loop, not straight to the UI, so that every update
    // the agent sent before it is delivered first.
    let (done_tx, mut done_rx) = tmpsc::unbounded_channel::<Result<String, String>>();

    let prompt = |text: String| {
        let (client, done_tx, session) = (client.clone(), done_tx.clone(), session.clone());
        tokio::spawn(async move {
            let result = client
                .request("session/prompt", acp::prompt_params(&session, &text))
                .await
                .map(|r| r["stopReason"].as_str().unwrap_or("end_turn").to_string())
                .map_err(|e| e.to_string());
            let _ = done_tx.send(result);
        });
    };
    if let Some(text) = first {
        prompt(text);
    }

    // Returns false when the connection is gone.
    let handle = |ev: Option<Incoming>, asking: &mut HashMap<String, Value>| -> bool {
        match ev {
            None | Some(Incoming::Closed) => {
                emit.event(Event::Closed { thread: thread.clone() });
                false
            }
            Some(Incoming::Notification { method, params }) => {
                if method == "_v9/terminal/output" || method == "_v9/terminal/exit" {
                    let id = params["terminalId"].as_str().unwrap_or("").to_string();
                    if method.ends_with("exit") {
                        emit.event(Event::TermExit { thread: thread.clone(), id, code: params["code"].as_i64().unwrap_or(0) });
                    } else if let Ok(data) = B64.decode(params["data"].as_str().unwrap_or("")) {
                        emit.event(Event::TermOutput { thread: thread.clone(), id, data });
                    }
                } else if method == "_v9/checkpoint_created" {
                    if let Some(cp) = checkpoint_row(&params["checkpoint"]) {
                        emit.event(Event::CheckpointCreated { thread: thread.clone(), checkpoint: cp });
                    }
                } else if method == "session/update" {
                    if let Some((_, update)) = acp::parse_update(&params) {
                        if !matches!(update, Update::Other(_)) {
                            emit.event(Event::Update { thread: thread.clone(), update });
                        }
                    }
                }
                true
            }
            Some(Incoming::Request { id, method, params }) => {
                match (method.as_str(), acp::parse_permission(&params)) {
                    ("session/request_permission", Some(p)) => {
                        let req = id.to_string();
                        asking.insert(req.clone(), id);
                        let options = p.options.into_iter().map(|o| OptionRow { id: o.id, name: o.name, kind: o.kind }).collect();
                        emit.event(Event::Permission { thread: thread.clone(), req, title: p.tool.title, options });
                    }
                    _ => client.respond(id, Err(RpcError::method_not_found(&method))),
                }
                true
            }
        }
    };

    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                None => break,
                Some(ThreadCmd::Prompt(text)) => prompt(text),
                Some(ThreadCmd::Ext(cmd)) => {
                    let (client, emit, thread, session) = (client.clone(), emit.clone(), thread.clone(), session.clone());
                    tokio::spawn(async move { run_ext(cmd, client, session, thread, emit).await });
                }
                Some(ThreadCmd::Cancel) => client.notify("session/cancel", json!({"sessionId": session})),
                Some(ThreadCmd::Answer(req, option)) => {
                    if let Some(id) = asking.remove(&req) {
                        let outcome = match option {
                            Some(o) => acp::permission_selected(&o),
                            None => acp::permission_cancelled(),
                        };
                        client.respond(id, Ok(outcome));
                    }
                }
            },
            ev = incoming.recv() => {
                if !handle(ev, &mut asking) {
                    break;
                }
            }
            Some(result) = done_rx.recv() => {
                while let Ok(ev) = incoming.try_recv() {
                    if !handle(Some(ev), &mut asking) {
                        return;
                    }
                }
                emit.event(Event::Done { thread: thread.clone(), result });
            }
        }
    }
}

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

fn checkpoint_row(v: &Value) -> Option<CheckpointRow> {
    Some(CheckpointRow { id: v["id"].as_str()?.to_string(), label: v["label"].as_str().unwrap_or("").to_string(), time: v["time"].as_i64().unwrap_or(0) })
}

/// The `_v9/*` extension requests. Failures become events too, so the UI can show them.
async fn run_ext(cmd: Cmd, client: AcpClient, session: String, thread: String, emit: Emit) {
    let ask = |method: &'static str, mut params: Value| {
        let client = client.clone();
        params["sessionId"] = json!(session);
        async move { client.request(method, params).await.map_err(|e| e.message) }
    };
    match cmd {
        Cmd::TermOpen { cols, rows, .. } => match ask("_v9/terminal/open", json!({"cols": cols, "rows": rows})).await {
            Ok(r) => emit.event(Event::TermOpened { thread, id: r["terminalId"].as_str().unwrap_or("").into(), rows, cols }),
            Err(error) => emit.event(Event::TermFailed { thread, error }),
        },
        Cmd::SetChoice { kind, via, value, .. } => {
            let (method, params) = acp::set_choice_request(&session, kind, &via, &value);
            match client.request(method, params).await {
                Ok(result) => {
                    // a config option answers with the whole new state; the older methods answer nothing
                    let choices = acp::parse_choices(&result);
                    if choices.is_empty() {
                        emit.event(Event::ChoiceSet { thread, kind, value });
                    } else {
                        emit.event(Event::Choices { thread, choices });
                    }
                }
                Err(e) => emit.event(Event::ChoiceFailed { thread, error: format!("Could not change that setting: {}", e.message) }),
            }
        }
        Cmd::TermInput { id, data, .. } => client.notify("_v9/terminal/input", json!({"terminalId": id, "data": B64.encode(data)})),
        Cmd::TermResize { id, cols, rows, .. } => client.notify("_v9/terminal/resize", json!({"terminalId": id, "cols": cols, "rows": rows})),
        Cmd::TermClose { id, .. } => {
            let _ = client.request("_v9/terminal/close", json!({"terminalId": id})).await;
        }
        Cmd::Checkpoints { .. } => {
            if let Ok(r) = ask("_v9/checkpoints", json!({})).await {
                let list = r["checkpoints"].as_array().map(|a| a.iter().filter_map(checkpoint_row).collect()).unwrap_or_default();
                emit.event(Event::Checkpoints { thread, list });
            }
        }
        Cmd::CreateCheckpoint { label, .. } => {
            if let Ok(r) = ask("_v9/checkpoint/create", json!({"label": label})).await {
                if let Some(checkpoint) = checkpoint_row(&r["checkpoint"]) {
                    emit.event(Event::CheckpointCreated { thread, checkpoint });
                }
            }
        }
        Cmd::Diff { from, to, .. } => {
            let params = json!({"from": from.unwrap_or_else(|| "head".into()), "to": to});
            let result = ask("_v9/diff", params).await.map(|r| DiffState {
                files: r["files"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|f| FileRow {
                                path: f["path"].as_str().unwrap_or("").into(),
                                status: f["status"].as_str().unwrap_or("").into(),
                                additions: f["additions"].as_u64().unwrap_or(0),
                                deletions: f["deletions"].as_u64().unwrap_or(0),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                patch: parse_patch(r["patch"].as_str().unwrap_or("")),
            });
            emit.event(Event::Diff { thread, result });
        }
        Cmd::Restore { checkpoint, .. } => {
            let result = ask("_v9/restore", json!({"checkpoint": checkpoint})).await.map(|r| {
                format!("Restored {} file(s), removed {}. A safety checkpoint was taken first.", r["restored"].as_u64().unwrap_or(0), r["removed"].as_u64().unwrap_or(0))
            });
            let ok = result.is_ok();
            emit.event(Event::Restored { thread: thread.clone(), result });
            if ok {
                if let Ok(r) = ask("_v9/checkpoints", json!({})).await {
                    let list = r["checkpoints"].as_array().map(|a| a.iter().filter_map(checkpoint_row).collect()).unwrap_or_default();
                    emit.event(Event::Checkpoints { thread, list });
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_proxy_is_told_apart_from_a_bad_folder() {
        assert_eq!(browse_error(RpcError::new(-32602, "unknown session")), BROWSE_UNSUPPORTED);
        assert_eq!(browse_error(RpcError::method_not_found("_v9/fs/list")), BROWSE_UNSUPPORTED);
        assert_eq!(browse_error(RpcError::new(-32602, "/x: No such file or directory")), "/x: No such file or directory");
    }

    #[test]
    fn resume_is_preferred_over_load() {
        let both = json!({"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}}});
        let load = json!({"agentCapabilities": {"loadSession": true, "sessionCapabilities": {}}});
        let none = json!({"agentCapabilities": {"promptCapabilities": {}}});
        assert_eq!(restore_method(&both), Some(Restore::Resume));
        assert_eq!(restore_method(&load), Some(Restore::Load));
        assert_eq!(restore_method(&none), None);
    }
}

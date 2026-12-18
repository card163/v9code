//! The side of the client that talks to proxies. It owns a tokio runtime; the UI sends
//! [`Cmd`]s and drains [`Out`]s each frame, so no UI code ever awaits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::mpsc as tmpsc;
use v9_core::acp::{self, Update};
use v9_core::client::{AcpClient, Incoming};
use v9_core::link::ProxyLink;
use v9_core::rpc::RpcError;
use v9_core::transport::connect_ws;

use v9_core::git;

use crate::diffview::parse_patch;
use crate::local::{self, AgentTerms, Shells};
use crate::model::{CheckpointRow, DiffState, Event, FileRow, OptionRow};

#[derive(Debug)]
pub enum Cmd {
    /// Connects, opens an ACP session and optionally sends the first prompt.
    /// `resume` is the ACP session id of an earlier run of this thread, if there is one.
    Open { thread: String, link: ProxyLink, cwd: String, prompt: Option<String>, images: Vec<acp::Image>, resume: Option<String> },
    Prompt { thread: String, text: String, images: Vec<acp::Image> },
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
    /// Fetches a file the agent made on its computer (the proxy's `v9/fetch_file`) into the local cache.
    Fetch { thread: String, path: String },
    /// Connects, initializes and reports who answered, without opening a session.
    Probe { connection: String, link: ProxyLink },
    /// Asks the proxy which agents it offers (the form's address and token, `key` identifies the ask).
    ListAgents { key: String, link: ProxyLink },
    /// Changes the permission mode or the model of the session.
    SetChoice { thread: String, kind: acp::ChoiceKind, via: acp::Via, value: String },
    /// Asks the agent, in a side session that stays out of the conversation, for a title (the
    /// first turn only) and a guess at what the user will say next. Answered with `Event::Assist`.
    Assist { thread: String, user: String, agent: String, want_title: bool, notice: Option<String> },
    /// Asks the agent, in its own side session, what code follows the caret. A newer ask makes an
    /// older one that is still running stale. Answered with `Event::Completion`.
    Complete { thread: String, id: u64, name: String, lang: String, prefix: String, suffix: String },
}

#[derive(Debug)]
pub enum Out {
    Question { thread: String, question: String, options: Vec<String>, reply: tokio::sync::oneshot::Sender<String> },
    Event(Event),
    Probe { connection: String, result: Result<String, String> },
    /// The agents a proxy offers and its default one.
    Agents { key: String, result: Result<(Vec<String>, Option<String>), String> },
}

enum ThreadCmd {
    Ext(Cmd),
    Prompt(String, Vec<acp::Image>),
    Cancel,
    Answer(String, Option<String>),
    Assist { user: String, agent: String, want_title: bool, notice: Option<String> },
    Complete { id: u64, name: String, lang: String, prefix: String, suffix: String },
}

pub struct Backend {
    cmds: tmpsc::UnboundedSender<Cmd>,
    pub out: mpsc::Receiver<Out>,
    focus: Arc<Mutex<Option<String>>>,
    _runtime: tokio::runtime::Runtime,
}

impl Backend {
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>) -> Backend {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(worker_threads()).thread_name("v9-backend").enable_all().build().expect("tokio runtime");
        let (cmds, rx) = tmpsc::unbounded_channel();
        let (out_tx, out) = mpsc::channel();
        let focus: Arc<Mutex<Option<String>>> = Arc::default();
        let emit = Emit { tx: out_tx, repaint, focus: focus.clone(), gate: Arc::default(), handle: runtime.handle().clone() };
        runtime.spawn(dispatch(rx, emit));
        Backend { cmds, out, focus, _runtime: runtime }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    /// The thread on screen. What the other threads stream does not wake the window: it is
    /// stored as it arrives and shows when the thread is opened.
    pub fn set_focus(&self, thread: Option<&str>) {
        let mut f = self.focus.lock().unwrap();
        if f.as_deref() != thread {
            *f = thread.map(String::from);
        }
    }
}

/// Every open thread keeps a connection, a reader and its tool calls on this runtime, so with
/// several agents at once two workers leave them waiting on each other. The workers are idle
/// threads when nothing happens, so a few more cost nothing.
fn worker_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8)
}

/// When the window was last asked to repaint, and whether a later ask is already waiting.
#[derive(Default)]
struct Gate {
    last: Mutex<Option<Instant>>,
    waiting: AtomicBool,
}

/// How often streamed words (agent text, tool output) repaint the window at most.
const STREAM_GAP: Duration = Duration::from_millis(33);
/// The same for terminal output, which should feel immediate.
const TERM_GAP: Duration = Duration::from_millis(10);

#[derive(Clone)]
pub(crate) struct Emit {
    tx: mpsc::Sender<Out>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    focus: Arc<Mutex<Option<String>>>,
    gate: Arc<Gate>,
    handle: tokio::runtime::Handle,
}

impl Emit {
    /// An `Emit` for tests in other modules.
    #[cfg(test)]
    pub(crate) fn for_test(tx: std::sync::mpsc::Sender<Out>, handle: tokio::runtime::Handle) -> Emit {
        Emit { tx, repaint: Arc::new(|| {}), focus: Arc::default(), gate: Arc::default(), handle }
    }

    fn out(&self, o: Out) {
        // How soon the window has to show this: at once for anything that changes what the user
        // can do (a request, a result, a status), within a frame or two for streamed words, and
        // not at all for words of a thread that is not on screen.
        let gap = match &o {
            Out::Event(e @ Event::Update { .. }) => (self.on_screen(e.thread())).then_some(STREAM_GAP),
            Out::Event(e @ Event::TermOutput { .. }) => (self.on_screen(e.thread())).then_some(TERM_GAP),
            _ => Some(Duration::ZERO),
        };
        let _ = self.tx.send(o);
        if let Some(gap) = gap {
            self.repaint_within(gap);
        }
    }

    fn on_screen(&self, thread: &str) -> bool {
        self.focus.lock().unwrap().as_deref() == Some(thread)
    }

    /// Repaints now if the last repaint was `gap` ago or more, otherwise once `gap` has passed
    /// since it; asks that arrive meanwhile ride along on that one repaint.
    fn repaint_within(&self, gap: Duration) {
        let wait = {
            let mut last = self.gate.last.lock().unwrap();
            let wait = last.map_or(Duration::ZERO, |t| gap.saturating_sub(t.elapsed()));
            if wait.is_zero() {
                *last = Some(Instant::now());
            }
            wait
        };
        if wait.is_zero() {
            (self.repaint)();
        } else if !self.gate.waiting.swap(true, Ordering::SeqCst) {
            let (gate, repaint) = (self.gate.clone(), self.repaint.clone());
            self.handle.spawn(async move {
                tokio::time::sleep(wait).await;
                *gate.last.lock().unwrap() = Some(Instant::now());
                gate.waiting.store(false, Ordering::SeqCst);
                repaint();
            });
        }
    }

    pub(crate) fn event(&self, e: Event) {
        self.out(Out::Event(e));
    }
}

async fn dispatch(mut rx: tmpsc::UnboundedReceiver<Cmd>, emit: Emit) {
    let mut threads: HashMap<String, tmpsc::UnboundedSender<ThreadCmd>> = HashMap::new();
    while let Some(cmd) = rx.recv().await {
        threads.retain(|_, t| !t.is_closed());
        match cmd {
            Cmd::Open { thread, link, cwd, prompt, images, resume } => {
                let (tx, trx) = tmpsc::unbounded_channel();
                threads.insert(thread.clone(), tx);
                tokio::spawn(run_thread(thread, link, cwd, prompt.map(|t| (t, images)), resume, trx, emit.clone()));
            }
            Cmd::Prompt { thread, text, images } => forward(&threads, &thread, ThreadCmd::Prompt(text, images), &emit),
            Cmd::Cancel { thread } => forward(&threads, &thread, ThreadCmd::Cancel, &emit),
            Cmd::Answer { thread, req, option } => forward(&threads, &thread, ThreadCmd::Answer(req, option), &emit),
            // a missing helper is no error worth showing: the title stays as it is
            Cmd::Assist { thread, user, agent, want_title, notice } => {
                if let Some(t) = threads.get(&thread) {
                    let _ = t.send(ThreadCmd::Assist { user, agent, want_title, notice });
                }
            }
            Cmd::Complete { thread, id, name, lang, prefix, suffix } => {
                if let Some(t) = threads.get(&thread) {
                    let _ = t.send(ThreadCmd::Complete { id, name, lang, prefix, suffix });
                }
            }
            Cmd::Checkpoints { ref thread }
            | Cmd::CreateCheckpoint { ref thread, .. }
            | Cmd::Diff { ref thread, .. }
            | Cmd::Restore { ref thread, .. }
            | Cmd::TermOpen { ref thread, .. }
            | Cmd::TermInput { ref thread, .. }
            | Cmd::TermResize { ref thread, .. }
            | Cmd::SetChoice { ref thread, .. }
            | Cmd::Fetch { ref thread, .. }
            | Cmd::TermClose { ref thread, .. } => {
                let thread = thread.clone();
                forward(&threads, &thread, ThreadCmd::Ext(cmd), &emit)
            }
            Cmd::Close { thread } => {
                threads.remove(&thread);
            }
            Cmd::ListAgents { key, link } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = list_agents(&link).await;
                    emit.out(Out::Agents { key, result });
                });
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

/// The agent names a proxy advertises in its `initialize` answer (`_meta.v9.agents`); an older proxy says none.
async fn list_agents(link: &ProxyLink) -> Result<(Vec<String>, Option<String>), String> {
    let (client, _incoming) = AcpClient::new(connect_ws(link).await?);
    let init = client.request("initialize", acp::initialize_params("v9-client", env!("CARGO_PKG_VERSION"))).await.map_err(|e| e.to_string())?;
    let meta = &init["_meta"]["v9"];
    let names = meta["agents"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok((names, meta["defaultAgent"].as_str().map(String::from)))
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
/// Client, incoming messages, session id, whether a restore was tried (and worked), choices, and whether the agent takes images.
type Opened = (AcpClient, tmpsc::UnboundedReceiver<Incoming>, String, Option<bool>, acp::Choices, bool, Vec<(String, String)>);

async fn open_session(link: &ProxyLink, cwd: &str, resume: Option<&str>, workspace: bool) -> Result<Opened, String> {
    let (client, mut incoming) = AcpClient::new(connect_ws(link).await?);
    let rpc = |e: RpcError| e.to_string();
    let mut init_params = acp::initialize_params_with("v9-client", env!("CARGO_PKG_VERSION"), workspace);
    if workspace {
        init_params["_meta"] = json!({"v9": {"computer": local::computer_info(cwd)}});
    }
    let init = client.request("initialize", init_params).await.map_err(rpc)?;
    // ACP: an agent takes images only when it says so
    let images = init["agentCapabilities"]["promptCapabilities"]["image"] == json!(true);
    let mut tried = None;
    if let (Some(old), Some(how)) = (resume, restore_method(&init)) {
        let method = if how == Restore::Resume { "session/resume" } else { "session/load" };
        let params = acp::new_session_params(cwd, vec![]);
        let params = json!({"sessionId": old, "cwd": params["cwd"], "mcpServers": params["mcpServers"]});
        if let Ok(result) = client.request(method, params).await {
            // a load streams the old conversation before it answers; this thread already shows it
            while let Ok(Incoming::Notification { .. }) = incoming.try_recv() {}
            return Ok((client, incoming, old.to_string(), Some(true), acp::parse_choices(&result), images, acp::parse_plugins(&result)));
        }
        tried = Some(false);
    } else if resume.is_some() {
        tried = Some(false);
    }
    let mut new = acp::new_session_params(cwd, vec![]);
    new["_meta"] = json!({"systemPrompt": {"append": acp::PLAN_RULE}});
    let s = client.request("session/new", new).await.map_err(rpc)?;
    let id = s["sessionId"].as_str().ok_or("the agent returned no session id")?.to_string();
    Ok((client, incoming, id, tried, acp::parse_choices(&s), images, acp::parse_plugins(&s)))
}

async fn run_thread(thread: String, link: ProxyLink, cwd: String, first: Option<(String, Vec<acp::Image>)>, resume: Option<String>, mut cmds: tmpsc::UnboundedReceiver<ThreadCmd>, emit: Emit) {
    let root = local::workspace(&cwd);
    // an open that hangs (a dead route, a proxy that never answers) must fail, or reconnecting stalls on it
    let opened = tokio::time::timeout(Duration::from_secs(30), open_session(&link, &cwd, resume.as_deref(), root.is_some()))
        .await
        .unwrap_or_else(|_| Err("timed out connecting to the agent".to_string()));
    let (client, mut incoming, session, restored, choices, images, plugins) = match opened {
        Ok(v) => v,
        Err(error) => return emit.event(Event::OpenFailed { thread, error }),
    };
    emit.event(Event::Opened { thread: thread.clone(), session: session.clone(), restored });
    emit.event(Event::TakesImages { thread: thread.clone(), yes: images });
    emit.event(Event::Plugins { thread: thread.clone(), list: plugins });
    if !choices.is_empty() {
        emit.event(Event::Choices { thread: thread.clone(), choices });
    }
    let mut asking: HashMap<String, Value> = HashMap::new();
    // A turn's result goes through this loop, not straight to the UI, so that every update
    // the agent sent before it is delivered first.
    let (done_tx, mut done_rx) = tmpsc::unbounded_channel::<(Result<String, String>, Option<String>)>();

    // the side session for titles and suggestions: its id once made, and the text it streamed
    let side: Arc<tokio::sync::Mutex<Option<String>>> = Arc::new(tokio::sync::Mutex::new(None));
    let side_text: Arc<std::sync::Mutex<HashMap<String, String>>> = Arc::default();

    let comp = Arc::new(CompSide::default());

    // the thread's own shells: they outlive this session, so a switch of agent keeps the user's terminals
    let shells = local::shells_for(&thread);
    shells.close_hidden();
    let agent_http = Arc::new(crate::agenthttp::AgentHttp::new(thread.clone(), emit.clone()));
    let agent_terms = Arc::new(AgentTerms::default());
    let agent_term = Arc::new(crate::agentterm::AgentTerm::new(shells.clone(), thread.clone(), root.clone(), emit.clone()));
    let prompt = |text: String, images: Vec<acp::Image>| {
        let (client, done_tx, session, root, emit, thread) = (client.clone(), done_tx.clone(), session.clone(), root.clone(), emit.clone(), thread.clone());
        tokio::spawn(async move {
            // a checkpoint of the project before every prompt, so what the agent changes can be seen and undone
            let mut before = None;
            if let Some(root) = &root {
                if let Ok(checkpoint) = git::create(root, &session, &format!("Before: {text}")).await {
                    before = Some(checkpoint.id.clone());
                    emit.event(Event::CheckpointCreated { thread, checkpoint: checkpoint_row(&checkpoint) });
                }
            }
            let result = client
                .request("session/prompt", acp::prompt_params_with(&session, &text, &images))
                .await
                .map(|r| r["stopReason"].as_str().unwrap_or("end_turn").to_string())
                .map_err(|e| e.to_string());
            let _ = done_tx.send((result, before));
        });
    };
    if let Some((text, images)) = first {
        prompt(text, images);
    }

    // Returns false when the connection is gone.
    let handle = |ev: Option<Incoming>, asking: &mut HashMap<String, Value>| -> bool {
        match ev {
            None | Some(Incoming::Closed) => {
                emit.event(Event::Closed { thread: thread.clone() });
                false
            }
            Some(Incoming::Notification { method, params }) => {
                if method == "session/update" {
                    if let Some((from, update)) = acp::parse_update(&params) {
                        if from != session {
                            // the side session: only its words matter
                            if let Update::AgentText(t) = update {
                                side_text.lock().unwrap().entry(from).or_default().push_str(&t);
                            }
                        } else if !matches!(update, Update::Other(_)) {
                            emit.event(Event::Update { thread: thread.clone(), update });
                        }
                    }
                }
                true
            }
            Some(Incoming::Request { id, method, params }) => {
                match (method.as_str(), acp::parse_permission(&params)) {
                    // the side session must not use tools; refuse rather than ask the user
                    ("session/request_permission", Some(p)) if p.session_id != session => client.respond(id, Ok(acp::permission_cancelled())),
                    ("session/request_permission", Some(p)) => {
                        let req = id.to_string();
                        asking.insert(req.clone(), id);
                        let options = p.options.into_iter().map(|o| OptionRow { id: o.id, name: o.name, kind: o.kind }).collect();
                        emit.event(Event::Permission { thread: thread.clone(), req, title: p.tool.title, options });
                    }
                    _ if method == "v9/ask_user" && root.is_some() => {
                        let question = params["question"].as_str().unwrap_or_default().trim();
                        let options = serde_json::from_value::<Vec<String>>(params["options"].clone()).unwrap_or_default();
                        if question.is_empty() || question.chars().count() > 500 || !(2..=10).contains(&options.len())
                            || options.iter().enumerate().any(|(i, s)| s.trim().is_empty() || s.chars().count() > 600
                                || options[..i].iter().any(|other| other.trim() == s.trim())) {
                            client.respond(id, Err(RpcError::new(-32602, "Expected a question and 2–10 distinct choices")));
                            return true;
                        }
                        let (reply, answer) = tokio::sync::oneshot::channel();
                        emit.out(Out::Question { thread: thread.clone(), question: question.to_owned(), options, reply });
                        let client = client.clone();
                        tokio::spawn(async move {
                            let result = answer.await.map(|text| json!({"text": text}))
                                .map_err(|_| RpcError::internal("Question dismissed. No option selected."));
                            client.respond(id, result);
                        });
                    }
                    _ if method == "v9/app" => {
                        // the window the agent operates
                        let (client, emit, thread, id) = (client.clone(), emit.clone(), thread.clone(), id);
                        tokio::spawn(async move {
                            let result = crate::appctl::call(&emit, &thread, &params).await;
                            client.respond(id, result);
                        });
                    }
                    _ if method == "v9/http" => {
                        // web requests made from this computer
                        let (client, agent_http, id) = (client.clone(), agent_http.clone(), id);
                        tokio::spawn(async move {
                            let result = agent_http.handle(&params).await;
                            client.respond(id, result);
                        });
                    }
                    _ if method == "v9/terminal" => {
                        // the terminal panel the agent reads and types into
                        let (client, agent_term, id) = (client.clone(), agent_term.clone(), id);
                        tokio::spawn(async move {
                            let result = agent_term.handle(&params).await;
                            client.respond(id, result);
                        });
                    }
                    _ if method == "v9/browser" || method == "v9/simulator" => {
                        // the browser and the iOS Simulator the agent drives
                        let (client, id) = (client.clone(), id);
                        tokio::spawn(async move {
                            let result = crate::devices::handle(&method, params).await;
                            client.respond(id, result);
                        });
                    }
                    _ if method.starts_with("fs/") || method.starts_with("terminal/") => {
                        // the agent works on the project through the client
                        let (client, root, terms, id) = (client.clone(), root.clone(), agent_terms.clone(), id);
                        tokio::spawn(async move {
                            let result = match method.as_str() {
                                "fs/read_text_file" => local::read_text(root, params).await,
                                "fs/write_text_file" => local::write_text(root, params).await,
                                _ => terms.handle(&method, &params, root.as_deref()).await,
                            };
                            client.respond(id, result);
                        });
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
                Some(ThreadCmd::Prompt(text, images)) => prompt(text, images),
                Some(ThreadCmd::Ext(cmd)) => {
                    let (client, emit, thread, session, root, shells) = (client.clone(), emit.clone(), thread.clone(), session.clone(), root.clone(), shells.clone());
                    tokio::spawn(async move { run_ext(cmd, client, session, thread, root, shells, emit).await });
                }
                Some(ThreadCmd::Assist { user, agent, want_title, notice }) => {
                    let (client, emit, thread, cwd, side, side_text) = (client.clone(), emit.clone(), thread.clone(), cwd.clone(), side.clone(), side_text.clone());
                    tokio::spawn(async move {
                        let prompt = assist_prompt(&user, &agent, want_title);
                        let (title, next) = side_ask(&client, &cwd, &side, &side_text, &prompt).await
                            .map(|reply| parse_assist(&reply)).unwrap_or_default();
                        let title = if want_title { title } else { None };
                        if notice.is_some() || title.is_some() || next.is_some() {
                            emit.event(Event::Assist { thread, title, next, notice });
                        }
                    });
                }
                Some(ThreadCmd::Complete { id, name, lang, prefix, suffix }) => {
                    // the newest ask wins: stop the one still running for the side session
                    comp.latest.store(id, std::sync::atomic::Ordering::SeqCst);
                    if let Some(old) = comp.current.lock().unwrap().clone() {
                        client.notify("session/cancel", json!({"sessionId": old}));
                    }
                    let (client, emit, thread, cwd, comp, side_text) = (client.clone(), emit.clone(), thread.clone(), cwd.clone(), comp.clone(), side_text.clone());
                    tokio::spawn(async move {
                        let prompt = completion_prompt(&name, &lang, &prefix, &suffix);
                        if let Some(reply) = comp_ask(&client, &cwd, &comp, &side_text, id, &prompt).await {
                            emit.event(Event::Completion { thread, id, text: clean_completion(&reply, &prefix) });
                        }
                    });
                }
                Some(ThreadCmd::Cancel) => client.notify("session/cancel", json!({"sessionId": session})),
                Some(ThreadCmd::Answer(req, option)) => {
                    if agent_term.answer(&req, option.clone()) || agent_http.answer(&req, option.clone()) {
                        continue;
                    }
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
            Some((result, before)) = done_rx.recv() => {
                while let Ok(ev) = incoming.try_recv() {
                    if !handle(Some(ev), &mut asking) {
                        return;
                    }
                }
                emit.event(Event::Done { thread: thread.clone(), result });
                // what this turn changed, for the review card in the conversation
                if let (Some(root), Some(checkpoint)) = (&root, before) {
                    if let Ok(d) = git::diff(root, &checkpoint, None).await {
                        let files = d.files.iter().map(|f| FileRow { path: f.path.clone(), status: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect();
                        emit.event(Event::TurnChanges { thread: thread.clone(), checkpoint, files });
                    }
                }
            }
        }
    }
}

/// What to ask the agent for: a title for the whole conversation and the user's likely next message.
fn assist_prompt(user: &str, agent: &str, want_title: bool) -> String {
    let cut = |s: &str, n: usize| -> String {
        let t: String = s.chars().take(n).collect();
        if s.chars().count() > n { format!("{t}…") } else { t }
    };
    let title = if want_title {
        "TITLE: a short title for this conversation, at most 20 characters (or 6 words), no quotes, no trailing punctuation\n"
    } else {
        ""
    };
    format!(
        "You help a chat client. Do not use any tools and do not touch any files. Read the exchange below and reply with exactly these lines, nothing else:\n{title}NEXT: the single most likely next message the user would send, written in the user's own voice, one short sentence (under 60 characters). If no follow-up is natural, write NEXT: -\nWrite in the same language as the user's message.\n\n[User]\n{}\n\n[Assistant]\n{}",
        cut(user, 600),
        cut(agent, 1500)
    )
}

/// Pulls the `TITLE:` and `NEXT:` lines out of the agent's answer.
fn parse_assist(reply: &str) -> (Option<String>, Option<String>) {
    let (mut title, mut next) = (None, None);
    let clean = |v: &str| -> Option<String> {
        let v = v.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」' | '`' | '*')).trim();
        (!v.is_empty() && v != "-" && v != "—").then(|| v.to_string())
    };
    for line in reply.lines() {
        let line = line.trim().trim_start_matches(['*', '#', ' ']);
        for (key, slot) in [("TITLE", &mut title), ("NEXT", &mut next)] {
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(v) = rest.trim_start_matches(['*']).strip_prefix([':', '：']) {
                    if slot.is_none() {
                        *slot = clean(v.trim_start_matches(['*']));
                    }
                }
            }
        }
    }
    (title, next)
}

/// Asks one question in the side session (made on first use) and returns its whole answer.
async fn side_ask(client: &AcpClient, cwd: &str, side: &tokio::sync::Mutex<Option<String>>, text: &std::sync::Mutex<HashMap<String, String>>, prompt: &str) -> Option<String> {
    // one question at a time, so the answers do not mix
    let mut slot = side.lock().await;
    if slot.is_none() {
        let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.ok()?;
        *slot = Some(s["sessionId"].as_str()?.to_string());
    }
    let id = slot.clone()?;
    text.lock().unwrap().remove(&id);
    client.request("session/prompt", acp::prompt_params(&id, prompt)).await.ok()?;
    // the last chunks may still be on their way to the loop that collects them
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    text.lock().unwrap().remove(&id)
}

/// The side session code completion uses (apart from the one for titles, so the two never wait
/// for each other), and which ask is the newest.
#[derive(Default)]
struct CompSide {
    /// The session id and how many asks it has answered; it is replaced now and then so its
    /// history stays short.
    slot: tokio::sync::Mutex<(Option<String>, u32)>,
    /// The session id, readable without waiting for an ask that is running.
    current: std::sync::Mutex<Option<String>>,
    latest: std::sync::atomic::AtomicU64,
}

const COMP_SESSION_ASKS: u32 = 12;

/// `None` when the ask went stale, or the agent failed.
async fn comp_ask(client: &AcpClient, cwd: &str, comp: &CompSide, text: &std::sync::Mutex<HashMap<String, String>>, id: u64, prompt: &str) -> Option<String> {
    use std::sync::atomic::Ordering;
    let mut slot = comp.slot.lock().await;
    if comp.latest.load(Ordering::SeqCst) != id {
        return None;
    }
    if slot.0.is_none() || slot.1 >= COMP_SESSION_ASKS {
        let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.ok()?;
        *slot = (Some(s["sessionId"].as_str()?.to_string()), 0);
        *comp.current.lock().unwrap() = slot.0.clone();
    }
    let sid = slot.0.clone()?;
    slot.1 += 1;
    text.lock().unwrap().remove(&sid);
    let stop = client.request("session/prompt", acp::prompt_params(&sid, prompt)).await.ok().and_then(|r| r["stopReason"].as_str().map(str::to_string));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let reply = text.lock().unwrap().remove(&sid);
    if stop.as_deref() == Some("cancelled") || comp.latest.load(Ordering::SeqCst) != id {
        return None;
    }
    reply
}

/// What to ask for: the code that goes at the caret, and nothing else.
fn completion_prompt(name: &str, lang: &str, prefix: &str, suffix: &str) -> String {
    format!(
        "You are a code completion engine inside an editor. Do not use any tools and do not touch any files. \
Continue the {lang} file `{name}` at the marker <CURSOR>. Reply with ONLY the text to insert at the marker: no explanation, no markdown fences, \
do not repeat code that is already there, match the indentation and style, at most 8 lines. If nothing sensible follows, reply with nothing.\n\n{prefix}<CURSOR>{suffix}"
    )
}

/// Takes the code out of the agent's answer: no fences, no echo of the text before the caret,
/// at most eight lines.
fn clean_completion(reply: &str, prefix: &str) -> String {
    let mut t = reply.trim_matches('\n').to_string();
    if t.trim_start().starts_with("```") {
        let body = t.trim_start().trim_start_matches('`');
        let body = body.split_once('\n').map_or("", |(_, rest)| rest);
        t = body.split("```").next().unwrap_or("").trim_matches('\n').to_string();
    }
    t = t.replace("<CURSOR>", "");
    // the agent sometimes starts again from the line the caret is on
    let line_start = prefix.rsplit('\n').next().unwrap_or("");
    if !line_start.trim().is_empty() {
        if let Some(rest) = t.strip_prefix(line_start) {
            t = rest.to_string();
        }
    }
    let lines: Vec<&str> = t.lines().take(8).collect();
    lines.join("\n").trim_end().to_string()
}

fn checkpoint_row(c: &git::Checkpoint) -> CheckpointRow {
    CheckpointRow { id: c.id.clone(), label: c.label.clone(), time: c.time }
}

/// Asks the proxy for a file of the agent's computer and keeps it under the cache folder, where
/// the system can open it; returns the local path.
/// Where the copy of a file of the agent's computer is kept on this computer.
pub fn fetched_copy(thread: &str, path: &str) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (thread, path).hash(&mut h);
    Some(dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("v9code").join("fetched").join(format!("{:016x}", h.finish())).join(name))
}

async fn fetch_file(client: &AcpClient, thread: &str, path: &str) -> Result<String, String> {
    let file = fetched_copy(thread, path).ok_or("no file name")?;
    let dir = file.parent().ok_or("no folder")?.to_path_buf();
    // the proxy deletes what it handed out after a while: a copy kept here is all that is left of it
    if file.is_file() {
        return Ok(file.to_string_lossy().into_owned());
    }
    let r = client.request("v9/fetch_file", json!({"path": path})).await.map_err(|e| e.message)?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().ok_or("no data")?).map_err(|e| e.to_string())?;
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    // written aside and renamed, so a half-written file is never taken for the copy
    let part = file.with_extension("part");
    tokio::fs::write(&part, bytes).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&part, &file).await.map_err(|e| e.to_string())?;
    Ok(file.to_string_lossy().into_owned())
}

const NO_PROJECT: &str = "Pick a project folder first: changes and checkpoints work on a folder on this computer.";

/// Everything that works on the project on this computer: checkpoints, diffs and the shell in
/// the panel. Failures become events too, so the UI can show them.
async fn run_ext(cmd: Cmd, client: AcpClient, session: String, thread: String, root: Option<std::path::PathBuf>, shells: Arc<Shells>, emit: Emit) {
    match cmd {
        Cmd::TermOpen { cols, rows, .. } => {
            // without a project the shell starts in the home folder
            let dir = root.clone().or_else(dirs::home_dir).unwrap_or_else(|| "/".into());
            match shells.open(&thread, &dir, cols, rows, emit.clone()) {
                Ok(id) => emit.event(Event::TermOpened { thread, id, rows, cols, name: None }),
                Err(error) => emit.event(Event::TermFailed { thread, error }),
            }
        }
        Cmd::Fetch { path, .. } => {
            let result = fetch_file(&client, &thread, &path).await;
            emit.event(Event::Fetched { thread, path, result });
        }
        Cmd::TermInput { id, data, .. } => shells.input(&id, &data),
        Cmd::TermResize { id, cols, rows, .. } => shells.resize(&id, cols, rows),
        Cmd::TermClose { id, .. } => shells.close(&id),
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
        Cmd::Checkpoints { .. } => {
            if let Some(root) = &root {
                if let Ok(list) = git::list(root, &session).await {
                    emit.event(Event::Checkpoints { thread, list: list.iter().map(checkpoint_row).collect() });
                }
            }
        }
        Cmd::CreateCheckpoint { label, .. } => {
            if let Some(root) = &root {
                if let Ok(c) = git::create(root, &session, &label).await {
                    emit.event(Event::CheckpointCreated { thread, checkpoint: checkpoint_row(&c) });
                }
            }
        }
        Cmd::Diff { from, to, .. } => {
            let result = match &root {
                None => Err(NO_PROJECT.to_string()),
                Some(root) => git::diff(root, &from.unwrap_or_else(|| "head".into()), to.as_deref()).await.map(|d| DiffState {
                    files: d.files.iter().map(|f| FileRow { path: f.path.clone(), status: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect(),
                    patch: parse_patch(&d.patch),
                }),
            };
            emit.event(Event::Diff { thread, result });
        }
        Cmd::Restore { checkpoint, .. } => {
            let result = match &root {
                None => Err(NO_PROJECT.to_string()),
                Some(root) => git::restore(root, &session, &checkpoint).await.map(|r| format!("Restored {} file(s), removed {}. A safety checkpoint was taken first.", r.restored, r.removed)),
            };
            let ok = result.is_ok();
            emit.event(Event::Restored { thread: thread.clone(), result });
            if let (true, Some(root)) = (ok, &root) {
                if let Ok(list) = git::list(root, &session).await {
                    emit.event(Event::Checkpoints { thread, list: list.iter().map(checkpoint_row).collect() });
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
    fn completion_answers_are_cleaned() {
        assert_eq!(clean_completion("```php\n$a = 1;\n```", "    "), "$a = 1;");
        assert_eq!(clean_completion("curl_exec($curl);", "    curl_"), "curl_exec($curl);");
        assert_eq!(clean_completion("    curl_exec($curl);", "    curl_"), "exec($curl);");
        let long: String = (1..=12).map(|n| format!("l{n}\n")).collect();
        assert_eq!(clean_completion(&long, "").lines().count(), 8);
        assert_eq!(clean_completion("\n\n", ""), "");
        let p = completion_prompt("a.php", "PHP", "foo(", ")");
        assert!(p.contains("foo(<CURSOR>)") && p.contains("a.php"));
    }

    #[test]
    fn assist_answer_is_parsed() {
        let (t, n) = parse_assist("TITLE: \"修复粘贴图片\"\nNEXT: 再加上拖拽支持");
        assert_eq!((t.as_deref(), n.as_deref()), (Some("修复粘贴图片"), Some("再加上拖拽支持")));
        let (t, n) = parse_assist("**NEXT:** run the tests");
        assert_eq!((t, n.as_deref()), (None, Some("run the tests")));
        assert_eq!(parse_assist("NEXT: -"), (None, None));
        assert_eq!(parse_assist("nothing useful"), (None, None));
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

    #[test]
    fn streamed_words_are_throttled_and_only_for_the_thread_on_screen() {
        use std::sync::atomic::AtomicUsize;
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let repaints = Arc::new(AtomicUsize::new(0));
        let counter = repaints.clone();
        let (tx, rx) = mpsc::channel();
        let emit = Emit {
            tx,
            repaint: Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            focus: Arc::new(Mutex::new(Some("a".to_string()))),
            gate: Arc::default(),
            handle: rt.handle().clone(),
        };
        let words = |thread: &str| Event::Update { thread: thread.into(), update: Update::AgentText("x".into()) };
        // another thread's words: stored, no repaint
        for _ in 0..200 {
            emit.event(words("b"));
        }
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(repaints.load(Ordering::SeqCst), 0);
        // the thread on screen: many words, few repaints, and the last one is not lost
        for _ in 0..200 {
            emit.event(words("a"));
        }
        std::thread::sleep(Duration::from_millis(120));
        let n = repaints.load(Ordering::SeqCst);
        assert!((1..=4).contains(&n), "{n} repaints for 200 words");
        // a request or a result is shown at once
        let before = repaints.load(Ordering::SeqCst);
        emit.event(Event::Done { thread: "b".into(), result: Ok("end_turn".into()) });
        assert_eq!(repaints.load(Ordering::SeqCst), before + 1);
        assert_eq!(rx.try_iter().count(), 401, "no event is dropped");
    }

    #[cfg(unix)]
    #[test]
    fn a_threads_shells_outlive_an_agent_switch_and_only_the_unseen_ones_close() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (tx, _rx) = mpsc::channel();
        let emit = Emit { tx, repaint: Arc::new(|| {}), focus: Arc::default(), gate: Arc::default(), handle: rt.handle().clone() };
        let a = local::shells_for("switch-test");
        assert!(Arc::ptr_eq(&a, &local::shells_for("switch-test")), "the same thread gets the same shells again");
        let mine = a.open("switch-test", &std::env::temp_dir(), 80, 24, emit.clone()).unwrap();
        let agents = a.open_hidden("switch-test", &std::env::temp_dir(), 80, 24, emit).unwrap();
        // a new agent session starts: what the user can see stays, what only the old agent had goes
        local::shells_for("switch-test").close_hidden();
        assert!(a.alive(&mine) && !a.alive(&agents));
        local::drop_shells("switch-test");
        assert!(!Arc::ptr_eq(&a, &local::shells_for("switch-test")));
        local::drop_shells("switch-test");
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_works_in_terminals_of_its_own_and_shows_one_when_the_user_must_answer() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (tx, rx) = mpsc::channel();
        let emit = Emit { tx, repaint: Arc::new(|| {}), focus: Arc::default(), gate: Arc::default(), handle: rt.handle().clone() };
        let make = |on: bool, emit: Emit| Arc::new(crate::agentterm::AgentTerm::new(Arc::new(Shells::default()), "t".into(), Some(std::env::temp_dir()), emit).forced(on));
        let off = make(false, emit.clone());
        let term = make(true, emit.clone());
        let text = |v: Result<Value, v9_core::rpc::RpcError>| v.unwrap()["text"].as_str().unwrap().to_string();
        rt.block_on(async {
            // off unless the user turned it on
            assert!(off.handle(&json!({"action": "read"})).await.is_err());
            // the user is asked before anything is typed; "for this thread" covers the rest
            let t = term.clone();
            let send = tokio::spawn(async move { t.handle(&json!({"action": "send", "text": "echo v9-$((20+22))"})).await });
            let mut seen = Vec::new();
            let req = loop {
                match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Out::Event(Event::Permission { req, title, .. }) => {
                        assert!(title.contains("echo v9-") && title.contains("main"), "{title}");
                        break req;
                    }
                    Out::Event(e) => seen.push(e),
                    _ => {}
                }
            };
            assert!(term.answer(&req, Some("allow_always".into())));
            let out = text(send.await.unwrap());
            assert!(out.contains("v9-42") && out.contains("[terminal main]"), "{out}");
            // a second task gets a terminal of its own
            let other = text(term.handle(&json!({"action": "send", "terminal": "other", "text": "echo second-$((1+1))"})).await);
            assert!(other.contains("second-2") && other.contains("[terminal other]"), "{other}");
            let main = text(term.handle(&json!({"action": "read"})).await);
            assert!(main.contains("v9-42") && !main.contains("second-2"), "terminals are separate: {main}");
            let list = text(term.handle(&json!({"action": "list"})).await);
            assert!(list.contains("main") && list.contains("other"), "{list}");
            // nothing of this reached the window's terminal panel
            while let Ok(o) = rx.try_recv() {
                if let Out::Event(e) = o {
                    seen.push(e);
                }
            }
            assert!(seen.iter().all(|e| !matches!(e, Event::TermOpened { .. } | Event::TermOutput { .. } | Event::TermReveal { .. })), "{seen:?}");
            // showing one puts it, as it is now, in the panel
            let shown = text(term.handle(&json!({"action": "show", "terminal": "main"})).await);
            assert!(shown.contains("terminal panel"), "{shown}");
            let mut kinds = Vec::new();
            while kinds.len() < 3 {
                match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Out::Event(Event::TermOpened { .. }) => kinds.push("opened"),
                    Out::Event(Event::TermOutput { data, .. }) => {
                        assert!(String::from_utf8_lossy(&data).contains("v9-42"), "the panel catches up with the screen");
                        kinds.push("output");
                    }
                    Out::Event(Event::TermReveal { .. }) => kinds.push("reveal"),
                    _ => {}
                }
            }
            assert_eq!(kinds, ["opened", "output", "reveal"]);
            assert!(text(term.handle(&json!({"action": "close", "terminal": "other"})).await).contains("closed"));
            assert!(term.handle(&json!({"action": "read", "terminal": "other"})).await.is_err());
            // a tab the user opened is visible to the agent as "panel 1", and what the user looks at is the default to read
            let mine = Arc::new(Shells::default());
            let (tx2, rx2) = mpsc::channel();
            let emit2 = Emit { tx: tx2, repaint: Arc::new(|| {}), focus: Arc::default(), gate: Arc::default(), handle: rt.handle().clone() };
            let user_id = mine.open("u", &std::env::temp_dir(), 80, 24, emit2.clone()).unwrap();
            mine.input(&user_id, b"echo from-the-users-tab\r");
            for _ in 0..100 {
                if mine.read(&user_id).is_some_and(|s| s.0.contains("from-the-users-tab\n")) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let sees = Arc::new(crate::agentterm::AgentTerm::new(mine.clone(), "u".into(), None, emit2).forced(true));
            let listed = text(sees.handle(&json!({"action": "list"})).await);
            assert!(listed.contains("panel 1") && listed.contains("a tab the user opened"), "{listed}");
            let named = text(sees.handle(&json!({"action": "read", "terminal": "panel 1"})).await);
            assert!(named.contains("from-the-users-tab") && named.contains("a tab the user opened"), "{named}");
            // nothing in front: no name reads main, which does not exist here
            assert!(sees.handle(&json!({"action": "read"})).await.is_err());
            crate::local::set_panel_front("u", Some(user_id.clone()));
            let front = text(sees.handle(&json!({"action": "read"})).await);
            assert!(front.contains("from-the-users-tab"), "no name reads what the user has in front: {front}");
            assert!(sees.handle(&json!({"action": "close", "terminal": "panel 1"})).await.is_err(), "the user's tabs are not the agent's to close");
            drop(rx2);
            // a refusal is an error the agent sees
            let asking = make(true, emit);
            let t = asking.clone();
            let denied = tokio::spawn(async move { t.handle(&json!({"action": "send", "text": "echo no"})).await });
            let req = loop {
                if let Out::Event(Event::Permission { req, .. }) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    break req;
                }
            };
            asking.answer(&req, Some("reject_once".into()));
            assert!(denied.await.unwrap().is_err());
        });
    }

    #[test]
    fn an_agent_operates_the_window_through_events() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (tx, rx) = mpsc::channel();
        let emit = Emit { tx, repaint: Arc::new(|| {}), focus: Arc::default(), gate: Arc::default(), handle: rt.handle().clone() };
        rt.block_on(async {
            let off = crate::appctl::call_if(false, &emit, "t", &json!({"op": "list"})).await;
            assert!(off.is_err(), "off unless the user allows it");
            let list = crate::appctl::call_if(true, &emit, "t", &json!({"op": "list"})).await.unwrap();
            assert!(list["text"].as_str().unwrap().contains("prefill_prompt"));
            assert!(crate::appctl::call_if(true, &emit, "t", &json!({"op": "format_disk"})).await.is_err());
            let e = emit.clone();
            let call = tokio::spawn(async move { crate::appctl::call_if(true, &e, "t", &json!({"op": "open_pane", "args": {"pane": "terminal"}})).await });
            // the window receives the request and answers it
            let (id, op, args) = loop {
                if let Out::Event(Event::AgentUi { id, op, args, .. }) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    break (id, op, args);
                }
            };
            assert_eq!((op.as_str(), args["pane"].as_str()), ("open_pane", Some("terminal")));
            crate::appctl::reply(id, Ok(json!({"front": "terminal"})));
            assert!(call.await.unwrap().unwrap()["text"].as_str().unwrap().contains("terminal"));
        });
    }
}

//! What the client remembers and how agent events change it.

use serde::{Deserialize, Serialize};
use v9_core::acp::{ChoiceKind, Choices, Update};
use v9_core::link::ProxyLink;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    /// `host:port` or a `ws://` URL.
    pub address: String,
    pub token: String,
    /// Agent name on the proxy; empty uses the proxy's default.
    pub agent: String,
}

/// One quota window of an account, as an agent last reported it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QuotaWindow {
    pub window: String,
    /// 0.0..=1.0 used.
    pub used: f64,
    /// Unix seconds.
    pub resets_at: u64,
}

/// Seconds the local clock is ahead of UTC.
pub fn local_offset() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        // `date +%z` -> "+0800"; where it is not there, UTC
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|z| {
                let z = z.trim();
                let sign = if z.starts_with('-') { -1 } else { 1 };
                let n: i64 = z.get(1..)?.parse().ok()?;
                Some(sign * ((n / 100) * 3600 + (n % 100) * 60))
            })
            .unwrap_or(0)
    })
}

/// The day number (days since 1970) where the user is: the local clock, not UTC.
pub fn local_day() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    ((now + local_offset()).max(0) / 86_400) as u64
}

impl Connection {
    pub fn link(&self) -> ProxyLink {
        ProxyLink::new(self.address.clone(), self.token.clone()).agent(self.agent.clone())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Directory on the machine the agent runs on.
    pub path: String,
    /// Further folders of the same project (the first one is `path`).
    #[serde(default)]
    pub extra: Vec<String>,
    /// Kept at the top of the project list.
    #[serde(default)]
    pub pinned: bool,
}

impl Project {
    /// Every folder of the project, the main one first.
    pub fn roots(&self) -> Vec<String> {
        std::iter::once(self.path.clone()).chain(self.extra.iter().cloned()).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanRow {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolItem {
    #[serde(default)]
    pub context: v9_core::acp::ToolContext,
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OptionRow {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// The messages of a conversation as plain text, to give a fresh agent session the history.
fn transcript(items: &[Item]) -> Option<String> {
    let mut out = String::new();
    for i in items {
        match i {
            Item::User(t) => out.push_str(&format!("User: {t}\n\n")),
            Item::Agent(t) => out.push_str(&format!("Assistant: {t}\n\n")),
            _ => {}
        }
    }
    // the latest part matters most: keep the tail of a very long one
    let keep: String = out.chars().rev().take(30_000).collect::<Vec<_>>().into_iter().rev().collect();
    (!keep.trim().is_empty()).then_some(keep.trim_end().to_string())
}

impl ToolItem {
    fn action(&self) -> &str {
        let title = self.title.trim();
        let name = title.rsplit("__").next().unwrap_or(title);
        let action = match name {
            "read_file" | "Read" => "Read files",
            "edit_file" | "write_file" | "Edit" | "Write" => "Edit files",
            "ask_user" => "Ask for a choice",
            "browser" => "Inspect browser",
            "terminal" => "Use terminal",
            "Grep" | "Glob" => "Search code",
            _ => match self.kind.as_str() {
                "read" => "Read files", "search" => "Search code", "fetch" => "Request web content",
                "edit" => "Edit files", "delete" => "Delete files", "move" => "Move files",
                _ => v9_core::acp::command_action(title).unwrap_or_else(|| {
                    if matches!(name, "run_command" | "Shell" | "Bash" | "Terminal" | "") { "Run shell command" }
                    else { title }
                }),
            },
        };
        action
    }

    pub fn explanation(&self) -> String {
        use crate::i18n::{tr, trf};
        if let Some(purpose) = &self.context.purpose {
            return purpose.clone();
        }
        let action = self.action();
        if let Some(target) = self.context.target.as_deref() {
            let template = match action {
                "Read files" => "Read {} to understand the current implementation",
                "Edit files" => "Edit {} to apply the requested changes",
                "Search code" => "Search {} for matching code",
                "Check code" => "Check {} for errors",
                "Run tests" => "Run tests for {} to check for regressions",
                "Build project" => "Build {} to verify it compiles",
                "Review changes" => "Review changes in {} to verify the edits",
                _ => return format!("{} · {target}", tr(action)),
            };
            return trf(template, &[target]);
        }
        tr(match action {
            "Search code" => "Search code to locate the relevant implementation",
            "Read files" => "Read files to understand the current implementation",
            "Inspect project files" => "Inspect the project layout to locate relevant files",
            "Review changes" => "Review changes to verify what was modified",
            "Check commit history" => "Check commit history to trace earlier changes",
            "Check code" => "Check code for compilation or lint errors",
            "Run tests" => "Run tests to check for regressions",
            "Build project" => "Build the project to verify it compiles",
            "Edit files" => "Edit files to apply the requested changes",
            _ => action,
        }).to_owned()
    }
}

pub fn tool_summary(tools: &[&ToolItem]) -> String {
    let mut labels = Vec::new();
    let mut failed = 0;
    for tool in tools {
        failed += usize::from(tool.status == "failed");
        let label = crate::i18n::tr(tool.action()).lines().next().unwrap_or_default();
        // Keep the latest action visible even during a long sequence of different tools.
        if let Some(i) = labels.iter().position(|s| *s == label) {
            labels.remove(i);
        }
        labels.push(label);
        if labels.len() > 3 { labels.remove(0); }
    }
    let sep = if crate::i18n::current() == crate::i18n::Lang::Zh { "、" } else { ", " };
    let mut text = labels.iter().map(|s| {
        if s.chars().count() > 32 { format!("{}…", s.chars().take(31).collect::<String>()) } else { s.to_string() }
    }).collect::<Vec<_>>().join(sep);
    if let Some(current) = tools.iter().rev().find(|t| matches!(t.status.as_str(), "pending" | "in_progress")).or_else(|| tools.last()) {
        if current.context.purpose.is_some() || current.context.target.is_some() || labels.len() == 1 {
            text = current.explanation();
        }
    }
    if tools.len() > 1 { text.push_str(&crate::i18n::trf(" · {} steps", &[&tools.len().to_string()])); }
    if failed > 0 { text.push_str(&crate::i18n::trf(", {} failed", &[&failed.to_string()])); }
    text
}

/// What the finished turn did, for a turn that worked (ran tools) but ended without a closing word
/// from the agent.
fn turn_summary(items: &[Item]) -> Option<String> {
    let from = items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
    let turn = &items[from..];
    let last_work = turn.iter().rposition(|i| matches!(i, Item::Tool(_)))?;
    if turn[last_work..].iter().any(|i| matches!(i, Item::Agent(t) if !t.trim().is_empty())) {
        return None;
    }
    let tools: Vec<&ToolItem> = turn.iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).collect();
    Some(tool_summary(&tools))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Item {
    User(String),
    /// Pictures sent with the message that follows: base64 JPEG thumbnails (see `attach::thumbnail`).
    Pics(Vec<String>),
    Agent(String),
    Thought(String),
    Tool(ToolItem),
    Permission { req: String, title: String, options: Vec<OptionRow>, answer: Option<String> },
    Plan(Vec<PlanRow>),
    Notice(String),
    /// What one turn did to the files, with a way back: restoring `checkpoint` undoes it.
    Changes { checkpoint: String, files: Vec<FileRow> },
    /// How long a turn took; folds the turn's working steps (tool calls, thoughts) away.
    Elapsed(u64),
}

/// A passing problem (the connection closed, the session was not restored): shown for a while above
/// the message box with a count, instead of piling up as lines in the conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub text: String,
    pub count: u32,
    pub at: std::time::Instant,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub connection: String,
    pub items: Vec<Item>,
    /// The ACP session this thread talks to; used to pick the conversation up again after a restart.
    #[serde(default)]
    pub session: Option<String>,
    /// What the agent of a forked or rewound thread must be told, since its new session remembers
    /// nothing: the earlier conversation, sent along with the next message.
    #[serde(default)]
    pub carry: Option<String>,
    /// Not persisted: whether an ACP session is open, and whether a turn is running.
    #[serde(skip)]
    pub live: bool,
    /// Not persisted: whether the connected agent takes images; unknown until it is connected.
    #[serde(skip)]
    pub takes_images: Option<bool>,
    /// Not persisted: recent passing problems, newest last.
    #[serde(skip)]
    pub alerts: Vec<Alert>,
    #[serde(skip)]
    pub connecting: bool,
    #[serde(skip)]
    pub busy: bool,
    /// Not persisted: when the running turn began.
    #[serde(skip)]
    pub turn_started: Option<std::time::Instant>,
    /// Not persisted: the agent's guess at the user's next message, shown in the empty input box.
    #[serde(skip)]
    pub suggestion: Option<String>,
    /// Not persisted: the proxy holds the checkpoints, per ACP session.
    #[serde(skip)]
    pub checkpoints: Vec<CheckpointRow>,
    #[serde(skip)]
    pub diff: Option<Result<DiffState, String>>,
    #[serde(skip)]
    pub restore_note: Option<String>,
    /// The shells in the terminal panel, one tab each.
    #[serde(skip)]
    pub terminals: Vec<Terminal>,
    /// The id of the terminal tab in front.
    #[serde(skip)]
    pub active_term: Option<String>,
    #[serde(skip)]
    pub terminal_error: Option<String>,
    /// A first shell has been requested and has not answered yet: do not request another one.
    #[serde(skip)]
    pub term_starting: bool,
    /// Not persisted: the modes and models the agent offers for this session.
    #[serde(skip)]
    pub choices: Choices,
    /// Not persisted: the slash commands the agent offers (name, description).
    #[serde(skip)]
    pub commands: Vec<(String, String)>,
    /// Not persisted: what the proxy attached to the session (name, description).
    #[serde(skip)]
    pub plugins: Vec<(String, String)>,
    /// Not persisted: context window used and its size, as the agent last reported.
    #[serde(skip)]
    pub usage: Option<(u64, u64)>,
    /// Tokens this conversation has taken in so far: the growth of its context window, summed.
    #[serde(default)]
    pub spent: u64,
    /// Not persisted: the context size last reported, to tell how much a new report adds.
    #[serde(skip)]
    pub last_used: u64,
    /// Not persisted: a turn ended while the thread was not on screen, so the agent was not asked
    /// for a next-message suggestion; it is asked when the thread is opened.
    #[serde(skip)]
    pub assist_owed: bool,
    /// Not persisted: this thread as JSON, kept so that saving only writes out again the threads
    /// that changed. Cleared whenever the thread is borrowed for writing (see [`State::thread_mut`]).
    #[serde(skip)]
    saved: Saved,
}

/// A thread's JSON for the state file, worked out once per change. Copies start empty, and two
/// threads are equal whatever they have cached.
#[derive(Default)]
struct Saved(std::sync::Mutex<Option<std::sync::Arc<Box<serde_json::value::RawValue>>>>);

impl Thread {
    /// Records a passing problem; the same one again only raises its count and restarts its timer.
    pub fn alert(&mut self, text: &str) {
        let now = std::time::Instant::now();
        match self.alerts.iter_mut().find(|a| a.text == text) {
            Some(a) => {
                a.count += 1;
                a.at = now;
            }
            None => self.alerts.push(Alert { text: text.into(), count: 1, at: now }),
        }
    }
}

impl Saved {
    fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn get(&self, thread: &Thread) -> Result<std::sync::Arc<Box<serde_json::value::RawValue>>, serde_json::Error> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(json) = &*slot {
            return Ok(json.clone());
        }
        let json = std::sync::Arc::new(serde_json::value::to_raw_value(thread)?);
        *slot = Some(json.clone());
        Ok(json)
    }
}

impl Clone for Saved {
    fn clone(&self) -> Saved {
        Saved::default()
    }
}

impl PartialEq for Saved {
    fn eq(&self, _: &Saved) -> bool {
        true
    }
}

impl std::fmt::Debug for Saved {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Saved")
    }
}

/// Writes the threads from their cached JSON; the result is the same as serialising them directly.
fn serialize_threads<S: serde::Serializer>(threads: &[Thread], s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::{Error, SerializeSeq};
    let mut seq = s.serialize_seq(Some(threads.len()))?;
    for t in threads {
        let json = t.saved.get(t).map_err(S::Error::custom)?;
        seq.serialize_element(&**json)?;
    }
    seq.end()
}

fn yes() -> bool {
    true
}

impl State {
    /// A first run: the agent permissions in Settings start on.
    pub fn fresh() -> State {
        State { agent_terminal: true, agent_app: true, agent_http: true, ..Default::default() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// Last non-maximized client area in logical window units.
    #[serde(default)]
    pub window_size: Option<[f32; 2]>,
    #[serde(default)]
    pub window_maximized: bool,
    pub connections: Vec<Connection>,
    pub projects: Vec<Project>,
    #[serde(serialize_with = "serialize_threads")]
    pub threads: Vec<Thread>,
    pub selected: Option<String>,
    /// "" follows the system, otherwise "light" or "dark".
    #[serde(default)]
    pub theme: String,
    /// "" (follow the system), "en" or "zh".
    #[serde(default)]
    pub language: String,
    /// Whisper language code for dictation; "" detects it.
    #[serde(default)]
    pub voice_lang: String,
    /// The microphone for dictation by name; "" is the system's default.
    #[serde(default)]
    pub voice_device: String,
    /// Dictation records only while the microphone button is held down.
    #[serde(default)]
    pub voice_hold: bool,
    /// Models (their id or their name, any case) the user marked as drawing on paid usage credits.
    #[serde(default)]
    pub credit_models: Vec<String>,
    /// Every model an agent has offered so far, `(id, name)`, so Settings can list them offline.
    #[serde(default)]
    pub seen_models: Vec<(String, String)>,
    /// The account quota each connection's agent last reported.
    #[serde(default)]
    pub limits: Vec<(String, Vec<QuotaWindow>)>,
    /// Tokens taken in per day, `(days since 1970 in local time, tokens)`, the last 30 days.
    #[serde(default)]
    pub daily: Vec<(u64, u64)>,
    /// The window shows the code editor instead of the chat.
    #[serde(default)]
    pub code_mode: bool,
    /// The window shows source control (the git state of the project).
    #[serde(default)]
    pub scm_mode: bool,
    /// The editor greys in a prediction of the code that follows the caret, written by a connected agent.
    #[serde(default)]
    pub inline_suggest: bool,
    /// Agents may read and type into the terminal panel (each typing asks first).
    #[serde(default = "yes")]
    pub agent_terminal: bool,
    /// Agents may operate the window (switch panes and threads, open files, fill the message box).
    #[serde(default = "yes")]
    pub agent_app: bool,
    /// Agents may make network requests from this computer (the first request to a host asks).
    #[serde(default = "yes")]
    pub agent_http: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointRow {
    pub id: String,
    pub label: String,
    pub time: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileRow {
    pub path: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiffState {
    pub files: Vec<FileRow>,
    pub patch: Vec<crate::diffview::FileDiff>,
}

/// A shell running on the proxy's machine, rendered by a terminal emulator.
#[derive(Clone)]
pub struct Terminal {
    pub id: String,
    /// Shared so the thread stays cloneable; only the UI thread locks it.
    pub parser: std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
    /// What the shell printed, most recent last, so a resize can lay it out again: a terminal grid
    /// cuts the lines when it gets narrower and cannot bring them back when it gets wider.
    pub history: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    pub exit: Option<i64>,
    /// The agent's name for it, when it is one of the agent's terminals shown in the panel.
    pub name: Option<String>,
}

/// How much output a terminal keeps to lay out again.
const HISTORY_MAX: usize = 1 << 20;

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Terminal({})", self.id)
    }
}

impl PartialEq for Terminal {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id && self.exit == o.exit
    }
}

impl Terminal {
    pub fn new(id: String, rows: u16, cols: u16) -> Terminal {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        Terminal { id, parser: std::sync::Arc::new(std::sync::Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 5000))), history: Default::default(), exit: None, name: None }
    }

    /// Shows output: the screen takes it, and it is kept for [`Terminal::reflow`].
    pub fn feed(&self, data: &[u8]) {
        self.parser.lock().unwrap().process(data);
        let mut h = self.history.lock().unwrap();
        h.extend_from_slice(data);
        if h.len() > HISTORY_MAX * 2 {
            // drop the oldest half, up to a line end so no line starts in the middle
            let cut = h.len() - HISTORY_MAX;
            let cut = h[cut..].iter().position(|&b| b == b'\n').map_or(cut, |i| cut + i + 1);
            h.drain(..cut);
        }
    }

    /// Resizes the screen by laying the kept output out again at the new size, so lines that were cut
    /// when the panel got narrow come back when it gets wide. `parser` is this terminal's locked screen.
    pub fn reflow(&self, parser: &mut vt100::Parser, rows: u16, cols: u16) {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        let mut fresh = vt100::Parser::new(nz(rows), nz(cols), 5000);
        {
            let h = self.history.lock().unwrap();
            let from = h.len().saturating_sub(HISTORY_MAX);
            fresh.process(&h[from..]);
        }
        *parser = fresh;
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        self.parser.lock().unwrap().set_size(nz(rows), nz(cols));
    }
}

/// Events from the backend, addressed to a thread.
#[derive(Debug, Clone)]
pub enum Event {
    /// `restored`: `None` if no earlier session was tried, `Some(true)` if it came back,
    /// `Some(false)` if the agent could not and a new one was started instead.
    Opened { thread: String, session: String, restored: Option<bool> },
    /// Whether the agent accepts images in a prompt (`promptCapabilities.image`).
    TakesImages { thread: String, yes: bool },
    /// What the proxy attached to the session (name, description).
    Plugins { thread: String, list: Vec<(String, String)> },
    OpenFailed { thread: String, error: String },
    Update { thread: String, update: Update },
    Permission { thread: String, req: String, title: String, options: Vec<OptionRow> },
    Done { thread: String, result: Result<String, String> },
    /// A title for the thread and a guess at the next message, from the agent's side session.
    Assist { thread: String, title: Option<String>, next: Option<String>, notice: Option<String> },
    /// What the agent says follows the caret in the editor; the UI hands it to the editor, the state ignores it.
    Completion { thread: String, id: u64, text: String },
    /// The files a finished turn changed, measured from the checkpoint taken before it.
    TurnChanges { thread: String, checkpoint: String, files: Vec<FileRow> },
    Closed { thread: String },
    /// What the agent offers to pick (permission mode, model), as it opened the session.
    Choices { thread: String, choices: Choices },
    /// A choice took effect.
    ChoiceSet { thread: String, kind: ChoiceKind, value: String },
    ChoiceFailed { thread: String, error: String },
    Checkpoints { thread: String, list: Vec<CheckpointRow> },
    CheckpointCreated { thread: String, checkpoint: CheckpointRow },
    Diff { thread: String, result: Result<DiffState, String> },
    Restored { thread: String, result: Result<String, String> },
    /// `name` is the agent's name for the shell when the agent put it in the panel.
    TermOpened { thread: String, id: String, rows: u16, cols: u16, name: Option<String> },
    TermFailed { thread: String, error: String },
    /// An agent is using the terminal: the window shows its panel.
    TermReveal { thread: String },
    /// An agent asks the window to do something (`appctl`); the window answers with `appctl::reply(id, ..)`.
    AgentUi { thread: String, id: u64, op: String, args: serde_json::Value },
    TermOutput { thread: String, id: String, data: Vec<u8> },
    TermExit { thread: String, id: String, code: i64 },
    /// A file the agent made on its own computer, fetched into a local cache (`path` as the agent wrote it).
    Fetched { thread: String, path: String, result: Result<String, String> },
}

impl Event {
    /// The thread the event belongs to.
    pub fn thread(&self) -> &str {
        use Event::*;
        match self {
            Opened { thread, .. } | TakesImages { thread, .. } | Plugins { thread, .. } | OpenFailed { thread, .. } | Update { thread, .. } | Permission { thread, .. }
            | Done { thread, .. } | Assist { thread, .. } | Completion { thread, .. } | TurnChanges { thread, .. } | Closed { thread } | Choices { thread, .. }
            | ChoiceSet { thread, .. } | ChoiceFailed { thread, .. } | Checkpoints { thread, .. } | CheckpointCreated { thread, .. } | Diff { thread, .. }
            | Restored { thread, .. } | TermOpened { thread, .. } | TermFailed { thread, .. } | TermReveal { thread } | AgentUi { thread, .. } | TermOutput { thread, .. } | TermExit { thread, .. } | Fetched { thread, .. } => thread,
        }
    }
}

pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{t:x}-{:x}", N.fetch_add(1, Ordering::Relaxed))
}

impl State {
    pub fn thread(&self, id: &str) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == id)
    }

    /// A thread to change. Every change to a thread goes through here (or [`Self::delete_project`]),
    /// which is what lets saving skip the threads that were not touched.
    pub fn thread_mut(&mut self, id: &str) -> Option<&mut Thread> {
        let t = self.threads.iter_mut().find(|t| t.id == id)?;
        t.saved.clear();
        Some(t)
    }

    pub fn connection(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// Counts tokens into today's total.
    pub fn add_daily(&mut self, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let today = local_day();
        match self.daily.last_mut() {
            Some((d, n)) if *d == today => *n += tokens,
            _ => self.daily.push((today, tokens)),
        }
        let keep = self.daily.len().saturating_sub(30);
        self.daily.drain(..keep);
    }

    /// Tokens taken in today.
    pub fn today_tokens(&self) -> u64 {
        let today = local_day();
        self.daily.iter().filter(|(d, _)| *d == today).map(|(_, n)| n).sum()
    }

    /// Whether an option carries the "requires usage credits" tag: the agent said so, or the user did.
    pub fn needs_credits(&self, o: &v9_core::acp::ChoiceOption) -> bool {
        o.credits || self.credit_models.iter().any(|m| m.eq_ignore_ascii_case(&o.value) || m.eq_ignore_ascii_case(&o.name))
    }

    /// Turns the mark on or off for a model, by its id.
    pub fn set_credit_model(&mut self, value: &str, name: &str, on: bool) {
        let hit = |m: &String| m.eq_ignore_ascii_case(value) || m.eq_ignore_ascii_case(name);
        if on {
            if !self.credit_models.iter().any(hit) {
                self.credit_models.push(value.to_string());
            }
        } else {
            self.credit_models.retain(|m| !hit(m));
        }
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn new_thread(&mut self, connection: &str, project: Option<&str>) -> String {
        let id = new_id();
        self.threads.push(Thread {
            id: id.clone(),
            title: "New thread".into(),
            project: project.map(String::from),
            connection: connection.into(),
            ..Default::default()
        });
        self.selected = Some(id.clone());
        id
    }

    pub fn delete_thread(&mut self, id: &str) {
        self.threads.retain(|t| t.id != id);
        if self.selected.as_deref() == Some(id) {
            self.selected = self.threads.last().map(|t| t.id.clone());
        }
    }

    pub fn delete_connection(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
        self.threads.retain(|t| t.connection != id);
        if self.selected.as_ref().is_some_and(|s| self.thread(s).is_none()) {
            self.selected = self.threads.last().map(|t| t.id.clone());
        }
    }

    pub fn delete_project(&mut self, id: &str) {
        self.projects.retain(|p| p.id != id);
        for t in self.threads.iter_mut().filter(|t| t.project.as_deref() == Some(id)) {
            t.saved.clear();
            t.project = None;
        }
    }

    /// A new thread holding the conversation up to and including item `index`.
    pub fn fork_at(&mut self, thread: &str, index: usize) -> Option<String> {
        let t = self.thread(thread)?;
        let items: Vec<Item> = t.items.get(..=index)?.to_vec();
        let (title, connection, project) = (format!("{} (fork)", t.title), t.connection.clone(), t.project.clone());
        let id = self.new_thread(&connection, project.as_deref());
        let nt = self.thread_mut(&id)?;
        nt.title = title;
        nt.carry = transcript(&items);
        nt.items = items;
        Some(id)
    }

    /// Takes item `index` and everything after it out of the conversation. The agent's session is
    /// dropped (it cannot forget), so the rest is carried to the next one. Returns the text of the
    /// removed message when it was the user's, to be edited and sent again.
    pub fn rewind_to(&mut self, thread: &str, index: usize) -> Option<String> {
        let t = self.thread_mut(thread)?;
        if t.busy || index >= t.items.len() {
            return None;
        }
        let removed: Vec<Item> = t.items.split_off(index);
        // the pictures that went with the message are part of it
        if matches!(t.items.last(), Some(Item::Pics(_))) {
            t.items.pop();
        }
        t.carry = transcript(&t.items);
        t.session = None;
        t.live = false;
        t.term_starting = false;
        t.connecting = false;
        t.suggestion = None;
        match removed.first() {
            Some(Item::User(text)) => Some(text.lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n").trim().to_string()),
            _ => Some(String::new()),
        }
    }

    /// Moves a thread to another connection (agent). The new agent has no session of its own, so it
    /// is given the conversation so far with the next message, the way a rewound thread is.
    pub fn switch_connection(&mut self, thread: &str, connection: &str) -> bool {
        let Some(t) = self.thread_mut(thread) else { return false };
        if t.busy || t.connection == connection {
            return false;
        }
        t.connection = connection.to_string();
        if !t.items.is_empty() {
            t.carry = transcript(&t.items);
        }
        t.session = None;
        t.live = false;
        t.term_starting = false;
        t.connecting = false;
        t.takes_images = None;
        t.choices = Default::default();
        t.suggestion = None;
        true
    }

    /// Adds the pictures of the message about to be pushed with `push_user`.
    pub fn push_pics(&mut self, thread: &str, pics: Vec<String>) {
        if pics.is_empty() {
            return;
        }
        if let Some(t) = self.thread_mut(thread) {
            t.items.push(Item::Pics(pics));
        }
    }

    /// Adds the user's message; the first one names the thread.
    pub fn push_user(&mut self, thread: &str, text: &str) {
        let Some(t) = self.thread_mut(thread) else { return };
        if t.items.iter().all(|i| !matches!(i, Item::User(_))) {
            t.title = title_from(text);
        }
        t.items.push(Item::User(text.to_string()));
        t.suggestion = None;
        t.busy = true;
        t.turn_started = Some(std::time::Instant::now());
    }

    pub fn apply(&mut self, ev: Event) {
        match ev {
            Event::Plugins { thread, list } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.plugins = list;
                }
            }
            Event::TakesImages { thread, yes } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.takes_images = Some(yes);
                }
            }
            Event::Opened { thread, session, restored } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.live = true;
                    t.connecting = false;
                    t.session = Some(session);
                    // only worth saying when there is history to forget
                    let has_history = t.items.iter().any(|i| !matches!(i, Item::Notice(_)));
                    if restored == Some(false) && has_history {
                        t.alert("The agent could not restore the earlier session, so this is a new one: it does not remember the messages above.");
                    }
                }
            }
            Event::OpenFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.live = false;
                    t.term_starting = false;
                    t.connecting = false;
                    t.busy = false;
                    t.alert(&error);
                }
            }
            Event::Closed { thread } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if t.live || t.connecting {
                        t.alert("The connection closed.");
                    }
                    t.live = false;
                    t.term_starting = false;
                    t.connecting = false;
                    t.busy = false;
                }
            }
            Event::Done { thread, result } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.busy = false;
                    if let Some(started) = t.turn_started.take() {
                        let from = t.items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
                        if t.items[from..].iter().any(|i| matches!(i, Item::Tool(_) | Item::Thought(_))) {
                            t.items.insert(from, Item::Elapsed(started.elapsed().as_secs()));
                        }
                    }
                    match result {
                        Ok(reason) if reason == "cancelled" => t.items.push(Item::Notice("Stopped.".into())),
                        Ok(_) => {
                            if let Some(summary) = turn_summary(&t.items) {
                                t.items.push(Item::Agent(summary));
                            }
                        }
                        Err(e) => t.alert(&e),
                    }
                }
            }
            Event::Completion { .. } => {}
            Event::Assist { thread, title, next, .. } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if let Some(title) = title {
                        t.title = title.chars().take(40).collect();
                    }
                    // an answer that arrives after the user has moved on is stale
                    if !t.busy {
                        t.suggestion = next.map(|n| n.chars().take(120).collect());
                    }
                }
            }
            Event::TurnChanges { thread, checkpoint, files } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if !files.is_empty() {
                        t.items.push(Item::Changes { checkpoint, files });
                    }
                }
            }
            Event::Permission { thread, req, title, options } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.items.push(Item::Permission { req, title, options, answer: None });
                }
            }
            Event::Update { thread, update } => {
                let mut added = 0;
                let mut new_limits: Option<(String, Vec<QuotaWindow>)> = None;
                if let Some(t) = self.thread_mut(&thread) {
                    match update {
                        Update::CurrentMode(id) => t.choices.set_current(ChoiceKind::Mode, &id),
                        Update::ConfigOptions(c) => t.choices = c,
                        Update::Commands(c) => t.commands = c,
                        Update::Usage { used, size, limits } => {
                            if !limits.is_empty() {
                                let key = t.connection.clone();
                                new_limits = Some((key, limits.iter().map(|l| QuotaWindow { window: l.window.clone(), used: l.used, resets_at: l.resets_at }).collect()));
                            }
                            t.usage = (size > 0).then_some((used, size));
                            // a report that is smaller than the last one (compaction, a new session) adds nothing
                            // the first report of a resumed thread is only its starting point
                            let add = if t.last_used == 0 && t.spent > 0 { 0 } else { used.saturating_sub(t.last_used) };
                            t.last_used = used;
                            t.spent += add;
                            added = add;
                        }
                        other => apply_update(&mut t.items, other),
                    }
                }
                self.add_daily(added);
                if let Some((key, windows)) = new_limits {
                    self.limits.retain(|(k, _)| *k != key);
                    self.limits.push((key, windows));
                }
            }
            Event::Choices { thread, choices } => {
                for o in choices.model.iter().flat_map(|c| &c.options) {
                    if !self.seen_models.iter().any(|(v, _)| *v == o.value) {
                        self.seen_models.push((o.value.clone(), o.name.clone()));
                    }
                }
                if let Some(t) = self.thread_mut(&thread) {
                    t.choices = choices;
                }
            }
            Event::ChoiceSet { thread, kind, value } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.choices.set_current(kind, &value);
                }
            }
            Event::ChoiceFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.alert(&error);
                }
            }
            Event::Checkpoints { thread, list } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.checkpoints = list;
                }
            }
            Event::CheckpointCreated { thread, checkpoint } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if t.checkpoints.iter().all(|c| c.id != checkpoint.id) {
                        t.checkpoints.push(checkpoint);
                    }
                }
            }
            Event::TermOpened { thread, id, rows, cols, name } => {
                if let Some(t) = self.thread_mut(&thread) {
                    match t.terminals.iter_mut().find(|x| x.id == id) {
                        Some(x) => x.name = name.or(x.name.take()),
                        None => {
                            let mut term = Terminal::new(id.clone(), rows, cols);
                            term.name = name;
                            t.terminals.push(term);
                        }
                    }
                    t.active_term = Some(id);
                    t.terminal_error = None;
                    t.term_starting = false;
                }
            }
            Event::TermReveal { .. } | Event::AgentUi { .. } | Event::Fetched { .. } => {}
            Event::TermFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.terminal_error = Some(error);
                    t.term_starting = false;
                }
            }
            Event::TermOutput { thread, id, data } => {
                if let Some(term) = self.thread_mut(&thread).and_then(|t| t.terminals.iter_mut().find(|t| t.id == id)) {
                    term.feed(&data);
                }
            }
            Event::TermExit { thread, id, code } => {
                if let Some(term) = self.thread_mut(&thread).and_then(|t| t.terminals.iter_mut().find(|t| t.id == id)) {
                    term.exit = Some(code);
                }
            }
            Event::Diff { thread, result } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.diff = Some(result);
                }
            }
            Event::Restored { thread, result } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.restore_note = Some(match result {
                        Ok(m) => m,
                        Err(e) => format!("Restore failed: {e}"),
                    });
                    // a failed restore may have moved nothing, a successful one changed every list
                    t.diff = None;
                }
            }
        }
    }
}

fn title_from(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(48).collect();
    if line.chars().count() > 48 {
        out.push('…');
    }
    if out.is_empty() { "New thread".into() } else { out }
}

fn apply_update(items: &mut Vec<Item>, update: Update) {
    match update {
        Update::AgentText(t) => match items.last_mut() {
            Some(Item::Agent(s)) => s.push_str(&t),
            _ => items.push(Item::Agent(t)),
        },
        Update::AgentThought(t) => match items.last_mut() {
            Some(Item::Thought(s)) => s.push_str(&t),
            _ => items.push(Item::Thought(t)),
        },
        Update::UserText(_) | Update::Usage { .. } | Update::Commands(_) | Update::CurrentMode(_) | Update::ConfigOptions(_) | Update::Other(_) => {}
        Update::ToolCall(c) => items.push(Item::Tool(ToolItem {
            context: c.context,
            id: c.id,
            title: c.title,
            kind: c.kind,
            status: if c.status.is_empty() { "pending".into() } else { c.status },
            text: c.text,
        })),
        Update::ToolCallUpdate { id, title, status, text, context } => {
            let found = items.iter_mut().rev().find_map(|i| match i {
                Item::Tool(t) if t.id == id => Some(t),
                _ => None,
            });
            if let Some(t) = found {
                if context.purpose.is_some() { t.context.purpose = context.purpose; }
                if context.target.is_some() { t.context.target = context.target; }
                if let Some(v) = title {
                    t.title = v;
                }
                if let Some(v) = status {
                    t.status = v;
                }
                if let Some(v) = text {
                    t.text = v;
                }
            }
        }
        Update::Plan(rows) => {
            let rows: Vec<PlanRow> = rows.into_iter().map(|r| PlanRow { content: r.content, status: r.status }).collect();
            // a plan belongs to one turn: update the one after the last user message, never an earlier turn's
            let turn = items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |n| n + 1);
            match items[turn..].iter_mut().rev().find(|i| matches!(i, Item::Plan(_))) {
                Some(slot) => *slot = Item::Plan(rows),
                None => items.push(Item::Plan(rows)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use v9_core::acp::{PlanEntry, ToolCall};

    fn state() -> (State, String) {
        let mut s = State::default();
        s.connections.push(Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: "A".into() });
        let id = s.new_thread("c", None);
        (s, id)
    }

    #[test]
    fn fork_and_rewind_carry_the_history() {
        let mut st = State::default();
        let id = st.new_thread("c", None);
        st.push_user(&id, "first");
        st.thread_mut(&id).unwrap().busy = false;
        st.thread_mut(&id).unwrap().items.push(Item::Agent("answer".into()));
        st.push_user(&id, "second");
        st.thread_mut(&id).unwrap().busy = false;
        let fork = st.fork_at(&id, 1).unwrap();
        let f = st.thread(&fork).unwrap();
        assert_eq!(f.items.len(), 2);
        assert!(f.carry.as_deref().unwrap().contains("User: first") && f.session.is_none());
        let text = st.rewind_to(&id, 2).unwrap();
        assert_eq!(text, "second");
        let t = st.thread(&id).unwrap();
        assert_eq!(t.items.len(), 2);
        assert!(!t.carry.as_deref().unwrap().contains("second"));
    }

    #[test]
    fn tool_purpose_survives_updates_and_old_records_still_load() {
        let mut items = Vec::new();
        let purpose = "查看 ui.rs，定位停止按钮的绘制位置";
        for update in [
            serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"1","title":"read_file","kind":"read",
                "rawInput":{"arguments":{"path":"/project/src/ui.rs","purpose":purpose}}}),
            serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"1","status":"completed"}),
        ] {
            let (_, event) = v9_core::acp::parse_update(&serde_json::json!({"sessionId":"s","update":update})).unwrap();
            apply_update(&mut items, event);
        }
        let Item::Tool(tool) = &items[0] else { panic!() };
        assert_eq!(tool.explanation(), purpose);
        assert_eq!(tool.context.target.as_deref(), Some("ui.rs"));
        assert_eq!(tool_summary(&[tool]), purpose);
        let old: ToolItem = serde_json::from_str(r#"{"id":"2","title":"cargo test","kind":"execute","status":"completed","text":""}"#).unwrap();
        assert_eq!(old.explanation(), crate::i18n::tr("Run tests to check for regressions"));
    }

    #[test]
    fn a_turn_that_only_worked_gets_a_summary() {
        let tool = |kind: &str, status: &str| Item::Tool(ToolItem { context: Default::default(), id: "t".into(), title: "x".into(), kind: kind.into(), status: status.into(), text: String::new() });
        let items = vec![Item::User("go".into()), tool("edit", "completed"), tool("execute", "failed")];
        let s = turn_summary(&items).unwrap();
        assert!(s.contains('1') && s.contains("failed") || s.contains('1'));
        let mut with_reply = items.clone();
        with_reply.push(Item::Agent("done".into()));
        assert_eq!(turn_summary(&with_reply), None);
        assert_eq!(turn_summary(&[Item::User("hi".into()), Item::Agent("hello".into())]), None);
    }

    #[test]
    fn streamed_text_merges_into_one_message() {
        let (mut s, id) = state();
        s.push_user(&id, "hello there");
        for t in ["a", "b"] {
            s.apply(Event::Update { thread: id.clone(), update: Update::AgentText(t.into()) });
        }
        let t = s.thread(&id).unwrap();
        assert_eq!(t.title, "hello there");
        assert!(t.busy);
        assert_eq!(t.items, vec![Item::User("hello there".into()), Item::Agent("ab".into())]);
        s.apply(Event::Done { thread: id.clone(), result: Ok("end_turn".into()) });
        assert!(!s.thread(&id).unwrap().busy);
    }

    #[test]
    fn context_growth_is_counted_per_thread_and_per_day() {
        let mut s = State::default();
        let id = s.new_thread("c", None);
        let report = |s: &mut State, used| s.apply(Event::Update { thread: id.clone(), update: Update::Usage { used, size: 200_000, limits: vec![] } });
        report(&mut s, 1000);
        report(&mut s, 3000);
        report(&mut s, 500); // compaction adds nothing
        report(&mut s, 900);
        assert_eq!(s.thread(&id).unwrap().spent, 3400);
        assert_eq!(s.today_tokens(), 3400);
    }

    #[test]
    fn the_user_can_mark_models_that_need_credits() {
        use v9_core::acp::{parse_choices, ChoiceOption};
        let (mut s, id) = state();
        let opt = |v: &str, n: &str, credits| ChoiceOption { value: v.into(), name: n.into(), description: String::new(), credits };
        assert!(!s.needs_credits(&opt("fable", "Fable 5.2", false)));
        s.set_credit_model("fable", "Fable 5.2", true);
        s.set_credit_model("fable", "Fable 5.2", true);
        assert_eq!(s.credit_models, vec!["fable"]);
        assert!(s.needs_credits(&opt("fable", "Fable 5.2", false)));
        assert!(s.needs_credits(&opt("FABLE", "x", false)), "matches the id in any case");
        s.set_credit_model("Haiku 5.5", "Haiku 5.5", true);
        assert!(s.needs_credits(&opt("haiku", "haiku 5.5", false)), "a name typed by hand matches the name in any case");
        assert!(s.needs_credits(&opt("x", "X", true)), "the agent's own mark counts");
        s.set_credit_model("fable", "Fable 5.2", false);
        assert_eq!(s.credit_models, vec!["Haiku 5.5"]);
        let offered = parse_choices(&serde_json::json!({"configOptions": [{"id": "model", "category": "model", "currentValue": "a", "options": [{"value": "a", "name": "A"}]}]}));
        s.apply(Event::Choices { thread: id.clone(), choices: offered.clone() });
        s.apply(Event::Choices { thread: id, choices: offered });
        assert_eq!(s.seen_models, vec![("a".to_string(), "A".to_string())]);
    }

    #[test]
    fn choices_follow_the_agent() {
        use v9_core::acp::{parse_choices, Update};
        let (mut s, id) = state();
        let offered = parse_choices(&serde_json::json!({"modes": {"currentModeId": "ask", "availableModes": [{"id": "ask", "name": "Ask"}, {"id": "code", "name": "Code"}]}}));
        s.apply(Event::Choices { thread: id.clone(), choices: offered });
        s.apply(Event::ChoiceSet { thread: id.clone(), kind: ChoiceKind::Mode, value: "code".into() });
        assert_eq!(s.thread(&id).unwrap().choices.mode.as_ref().unwrap().current, "code");
        s.apply(Event::Update { thread: id.clone(), update: Update::CurrentMode("ask".into()) });
        assert_eq!(s.thread(&id).unwrap().choices.mode.as_ref().unwrap().current, "ask");
        assert!(s.thread(&id).unwrap().items.is_empty(), "a mode switch is not a message");
        s.apply(Event::ChoiceFailed { thread: id.clone(), error: "nope".into() });
        assert!(s.thread(&id).unwrap().items.is_empty());
        assert_eq!(s.thread(&id).unwrap().alerts[0].text, "nope");
    }

    #[test]
    fn tool_calls_update_in_place() {
        let (mut s, id) = state();
        let call = ToolCall { context: Default::default(), id: "t1".into(), title: "Read".into(), kind: "read".into(), status: "in_progress".into(), text: String::new() };
        s.apply(Event::Update { thread: id.clone(), update: Update::ToolCall(call) });
        s.apply(Event::Update { thread: id.clone(), update: Update::AgentText("between".into()) });
        s.apply(Event::Update { thread: id.clone(), update: Update::ToolCallUpdate { context: Default::default(), id: "t1".into(), title: None, status: Some("completed".into()), text: Some("ok".into()) } });
        let items = &s.thread(&id).unwrap().items;
        assert_eq!(items.len(), 2);
        let Item::Tool(t) = &items[0] else { panic!() };
        assert_eq!((t.status.as_str(), t.text.as_str(), t.title.as_str()), ("completed", "ok", "Read"));
    }

    #[test]
    fn switching_agent_hands_over_the_conversation() {
        let mut s = State::default();
        let id = s.new_thread("a", None);
        s.push_user(&id, "hello");
        assert!(!s.switch_connection(&id, "b"), "not while the agent is working");
        s.thread_mut(&id).unwrap().busy = false;
        assert!(s.switch_connection(&id, "b"));
        let t = s.thread(&id).unwrap();
        assert_eq!(t.connection, "b");
        assert!(t.carry.as_deref().is_some_and(|c| c.contains("hello")));
        assert!(!s.switch_connection(&id, "b"));
    }

    #[test]
    fn plans_replace_each_other() {
        let (mut s, id) = state();
        for status in ["pending", "completed"] {
            let p = Update::Plan(vec![PlanEntry { content: "x".into(), status: status.into() }]);
            s.apply(Event::Update { thread: id.clone(), update: p });
        }
        let plans: Vec<_> = s.thread(&id).unwrap().items.iter().filter(|i| matches!(i, Item::Plan(_))).collect();
        assert_eq!(plans.len(), 1);
    }

    #[test]
    fn a_new_turn_gets_its_own_plan() {
        let (mut s, id) = state();
        let plan = |status: &str| Update::Plan(vec![PlanEntry { content: "x".into(), status: status.into() }]);
        s.apply(Event::Update { thread: id.clone(), update: plan("completed") });
        s.thread_mut(&id).unwrap().items.push(Item::User("next".into()));
        s.apply(Event::Update { thread: id.clone(), update: plan("pending") });
        let n = s.thread(&id).unwrap().items.iter().filter(|i| matches!(i, Item::Plan(_))).count();
        assert_eq!(n, 2);
    }

    #[test]
    fn failures_and_closes_leave_a_notice() {
        let (mut s, id) = state();
        s.thread_mut(&id).unwrap().connecting = true;
        s.apply(Event::OpenFailed { thread: id.clone(), error: "401".into() });
        assert_eq!(s.thread(&id).unwrap().alerts[0].text, "401");
        s.apply(Event::Closed { thread: id.clone() });
        assert_eq!(s.thread(&id).unwrap().alerts.len(), 1, "a thread that was never live reports nothing");
        s.apply(Event::Opened { thread: id.clone(), session: "s".into(), restored: None });
        s.apply(Event::Closed { thread: id.clone() });
        let t = s.thread(&id).unwrap();
        assert!(t.items.is_empty(), "a closed connection is an alert, not a line in the conversation");
        assert_eq!((t.alerts[1].text.as_str(), t.alerts[1].count), ("The connection closed.", 1));
        s.apply(Event::Opened { thread: id.clone(), session: "s".into(), restored: None });
        s.apply(Event::Closed { thread: id.clone() });
        assert_eq!(s.thread(&id).unwrap().alerts[1].count, 2, "the same problem again is counted");
    }

    #[test]
    fn deleting_things_cleans_up() {
        let (mut s, id) = state();
        let other = s.new_thread("c", None);
        s.delete_thread(&other);
        assert_eq!(s.selected.as_deref(), Some(id.as_str()));
        s.delete_connection("c");
        assert!(s.threads.is_empty() && s.selected.is_none());
    }

    #[test]
    fn checkpoints_dedupe_and_diffs_replace() {
        let (mut s, id) = state();
        let cp = CheckpointRow { id: "a".into(), label: "x".into(), time: 1 };
        for _ in 0..2 {
            s.apply(Event::CheckpointCreated { thread: id.clone(), checkpoint: cp.clone() });
        }
        assert_eq!(s.thread(&id).unwrap().checkpoints.len(), 1);
        s.apply(Event::Diff { thread: id.clone(), result: Err("not a git repository".into()) });
        assert!(matches!(s.thread(&id).unwrap().diff, Some(Err(_))));
        s.apply(Event::Restored { thread: id.clone(), result: Ok("Restored 1 file.".into()) });
        let t = s.thread(&id).unwrap();
        assert!(t.diff.is_none());
        assert_eq!(t.restore_note.as_deref(), Some("Restored 1 file."));
    }

    #[test]
    fn terminal_output_is_emulated_and_stale_ids_are_ignored() {
        let (mut s, id) = state();
        s.apply(Event::TermOpened { thread: id.clone(), id: "t1".into(), rows: 4, cols: 20, name: None });
        s.apply(Event::TermOutput { thread: id.clone(), id: "t1".into(), data: b"hello\r\n\x1b[31mred\x1b[0m".to_vec() });
        s.apply(Event::TermOutput { thread: id.clone(), id: "old".into(), data: b"ignored".to_vec() });
        let term = &s.thread(&id).unwrap().terminals[0];
        assert_eq!(term.parser.lock().unwrap().screen().contents(), "hello\nred");
        s.apply(Event::TermExit { thread: id.clone(), id: "t1".into(), code: 2 });
        assert_eq!(s.thread(&id).unwrap().terminals[0].exit, Some(2));
        // a second shell is a second tab, and the newest is in front
        s.apply(Event::TermOpened { thread: id.clone(), id: "t2".into(), rows: 4, cols: 20, name: None });
        s.apply(Event::TermOutput { thread: id.clone(), id: "t2".into(), data: b"two".to_vec() });
        let t = s.thread(&id).unwrap();
        assert_eq!((t.terminals.len(), t.active_term.as_deref()), (2, Some("t2")));
        assert_eq!(t.terminals[0].parser.lock().unwrap().screen().contents(), "hello\nred");
        assert_eq!(t.terminals[1].parser.lock().unwrap().screen().contents(), "two");
        s.apply(Event::TermFailed { thread: id.clone(), error: "no".into() });
        assert_eq!(s.thread(&id).unwrap().terminal_error.as_deref(), Some("no"));
    }

    #[test]
    fn long_titles_are_cut() {
        assert_eq!(title_from("   "), "New thread");
        assert!(title_from(&"x".repeat(100)).ends_with('…'));
    }

    #[test]
    fn saving_rewrites_only_the_threads_that_changed() {
        let (mut s, a) = state();
        let b = s.new_thread("c", None);
        s.push_user(&a, "first");
        s.push_user(&b, "second");
        let plain = |s: &State| serde_json::to_string(&s.clone()).unwrap(); // a copy has no cache: the reference
        assert_eq!(serde_json::to_string(&s).unwrap(), plain(&s));
        let cached = |s: &State, id: &str| s.thread(id).unwrap().saved.get(s.thread(id).unwrap()).unwrap();
        let (a1, b1) = (cached(&s, &a), cached(&s, &b));

        // nothing changed: the same JSON is reused, not made again
        serde_json::to_string(&s).unwrap();
        assert!(std::sync::Arc::ptr_eq(&a1, &cached(&s, &a)));

        // a change to one thread is saved, and the other is left alone
        s.push_user(&a, "third");
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("third") && json.contains("second"));
        assert_eq!(json, plain(&s));
        assert!(!std::sync::Arc::ptr_eq(&a1, &cached(&s, &a)));
        assert!(std::sync::Arc::ptr_eq(&b1, &cached(&s, &b)));

        // events and removing a project change threads the same way
        s.apply(Event::Update { thread: b.clone(), update: Update::AgentText("streamed".into()) });
        assert!(serde_json::to_string(&s).unwrap().contains("streamed"));
        s.projects.push(Project { id: "p".into(), name: "p".into(), ..Default::default() });
        s.thread_mut(&a).unwrap().project = Some("p".into());
        serde_json::to_string(&s).unwrap();
        s.delete_project("p");
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, plain(&s));
        assert!(!json.contains("\"project\":\"p\""));

        // what is read back is what was written
        let back: State = serde_json::from_str(&json).unwrap();
        assert_eq!(back.threads.len(), 2);
        assert_eq!(back.thread(&b).unwrap().items, s.thread(&b).unwrap().items);
    }

    #[test]
    fn a_resized_terminal_gets_its_cut_lines_back() {
        let t = Terminal::new("t1".into(), 5, 80);
        t.feed(format!("{}\r\nend\r\n", "x".repeat(60)).as_bytes());
        let mut p = t.parser.lock().unwrap();
        t.reflow(&mut p, 5, 20);
        // the long line wraps over three rows of 20, and is still one line
        assert_eq!(p.screen().size().1.get(), 20);
        assert!(p.screen().row_wrapped(0) && p.screen().row_wrapped(1) && !p.screen().row_wrapped(2));
        assert_eq!(p.screen().contents(), format!("{}\nend", "x".repeat(60)));
        t.reflow(&mut p, 5, 80);
        assert_eq!(p.screen().contents(), format!("{}\nend", "x".repeat(60)));
    }
}

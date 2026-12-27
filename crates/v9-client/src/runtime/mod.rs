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

pub mod attachments;
mod usage;
mod dispatch;
mod emit;
mod ext;
mod session;
mod spreadsheets;
#[cfg(any(windows, test))]
mod windows_documents;
mod side;
mod thread;
#[cfg(target_os = "macos")]
mod plugins;
#[cfg(test)]
mod tests;

pub use self::ext::fetched_copy;
pub(crate) use self::emit::Emit;
use self::{dispatch::*, ext::*, session::*, side::*, thread::*};

#[derive(Debug)]
pub enum Cmd {
    /// Connects, opens an ACP session and optionally sends the first prompt.
    /// `resume` is the ACP session id of an earlier run of this thread, if there is one.
    Open { thread: String, link: ProxyLink, cwd: String, prompt: Option<String>, images: Vec<acp::Image>, resume: Option<String> },
    Prompt { thread: String, text: String, images: Vec<acp::Image> },
    BotPrompt { thread: String, text: String, images: Vec<acp::Image>, via: acp::Via, model: String, previous: String },
    Cancel { thread: String },
    /// `None` declines (cancels) the request.
    Answer { thread: String, req: String, option: Option<String> },
    Close { thread: String },
    /// The thread was deleted: the proxy removes what its agent kept of the session (`v9/forget_session`), then the connection closes.
    Forget { thread: String },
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
    /// Asks the proxy for the history of its memory (`host` identifies the server).
    Stats { host: String, link: ProxyLink },
    /// Asks the proxy which agents it offers (the form's address and token, `key` identifies the ask).
    ListAgents { key: String, link: ProxyLink },
    /// Redeems a reset on the same agent connection that offered it.
    RedeemUsage { thread: String, claim: v9_core::quota::Claim },
    /// Changes the permission mode or the model of the session.
    SetChoice { thread: String, kind: acp::ChoiceKind, via: acp::Via, value: String },
    /// Asks the agent, in a side session that stays out of the conversation, for a title (the
    /// first turn only) and a guess at what the user will say next. Answered with `Event::Assist`.
    Assist { thread: String, user: String, agent: String, want_title: bool, notice: Option<String> },
    /// Asks the agent, in its own side session, what code follows the caret. A newer ask makes an
    /// older one that is still running stale. Answered with `Event::Completion`.
    Complete { thread: String, id: u64, name: String, lang: String, prefix: String, suffix: String },
}

impl Cmd {
    /// The thread the command is for, if it is for one.
    pub fn thread(&self) -> Option<&str> {
        use Cmd::*;
        match self {
            Open { thread, .. } | Prompt { thread, .. } | BotPrompt { thread, .. } | Cancel { thread } | Answer { thread, .. } | Close { thread } | Forget { thread } | Checkpoints { thread }
            | CreateCheckpoint { thread, .. } | Diff { thread, .. } | Restore { thread, .. } | TermOpen { thread, .. } | TermInput { thread, .. } | TermResize { thread, .. }
            | TermClose { thread, .. } | Fetch { thread, .. } | RedeemUsage { thread, .. } | SetChoice { thread, .. } | Assist { thread, .. } | Complete { thread, .. } => Some(thread),
            Probe { .. } | Stats { .. } | ListAgents { .. } => None,
        }
    }
}

#[derive(Debug)]
pub enum Out {
    Recovering { thread: String, active: bool },
    Question { thread: String, question: String, options: Vec<String>, reply: tokio::sync::oneshot::Sender<String> },
    Event(Event),
    Probe { connection: String, result: Result<String, String> },
    /// A proxy's memory history: unix seconds, process KiB, service MiB, connections, agents.
    Stats { host: String, result: Result<Vec<[u64; 5]>, String> },
    /// The agents a proxy offers and its default one.
    Agents { key: String, result: Result<(Vec<String>, Option<String>), String> },
    AgentUsage { thread: String, link: ProxyLink, started: Instant, snapshot: v9_core::quota::UsageSnapshot },
    UsageRedeemed { key: String, result: Result<v9_core::quota::ResetResponse, i64> },
}

enum ThreadCmd {
    Ext(Cmd),
    Forget,
    Prompt(String, Vec<acp::Image>, Option<(acp::Via, String, String)>),
    Cancel,
    Answer(String, Option<String>),
    Assist { user: String, agent: String, want_title: bool, notice: Option<String> },
    Complete { id: u64, name: String, lang: String, prefix: String, suffix: String },
}

/// Looks at every command before it goes to the backend; true means it was dealt with elsewhere.
type Intercept = Box<dyn Fn(&Cmd) -> bool + Send>;

pub struct Backend {
    cmds: tmpsc::UnboundedSender<Cmd>,
    intercept: Mutex<Option<Intercept>>,
    pub out: mpsc::Receiver<Out>,
    focus: tokio::sync::watch::Sender<Option<String>>,
    _runtime: tokio::runtime::Runtime,
}

impl Backend {
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>) -> Backend {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(worker_threads()).thread_name("v9-backend").enable_all().build().expect("tokio runtime");
        let (cmds, rx) = tmpsc::unbounded_channel();
        let (out_tx, out) = mpsc::channel();
        let (focus, _) = tokio::sync::watch::channel(None);
        let emit = Emit { tx: out_tx, repaint, focus: focus.clone(), gate: Arc::default(), handle: runtime.handle().clone() };
        runtime.spawn(dispatch(rx, emit));
        Backend { cmds, intercept: Mutex::new(None), out, focus, _runtime: runtime }
    }

    pub fn send(&self, cmd: Cmd) {
        if self.intercept.lock().ok().and_then(|slot| slot.as_ref().map(|f| f(&cmd))).unwrap_or(false) {
            return;
        }
        let _ = self.cmds.send(cmd);
    }

    /// Commands for threads that live on another device are taken before they reach a local agent.
    pub fn set_intercept(&self, f: impl Fn(&Cmd) -> bool + Send + 'static) {
        if let Ok(mut slot) = self.intercept.lock() {
            *slot = Some(Box::new(f));
        }
    }

    /// The thread on screen. What the other threads stream does not wake the window: it is
    /// stored as it arrives and shows when the thread is opened.
    pub fn set_focus(&self, thread: Option<&str>) {
        self.focus.send_if_modified(|focus| {
            if focus.as_deref() == thread { return false }
            *focus = thread.map(String::from);
            true
        });
    }
}

/// Every open thread keeps a connection, a reader and its tool calls on this runtime, so with
/// several agents at once two workers leave them waiting on each other. The workers are idle
/// threads when nothing happens, so a few more cost nothing.
fn worker_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8)
}

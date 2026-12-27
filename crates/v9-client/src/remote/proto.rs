//! What the two devices say to each other once the encrypted channel is up. One JSON message each.
//!
//! The controlled device is the host: it owns the conversations. The controlling device (the viewer)
//! sees them and gives commands; the host carries them out as if the user had done it on its own screen.

use serde::{Deserialize, Serialize};

use crate::model::Item;

/// 2: the viewer streams what is typed in its box (`ToHost::Draft`).
/// 3: the viewer can start a thread in one of the host's projects (`ToHost::NewThread`).
/// 4: rename and delete threads on the host.
/// 5: encrypted composer attachments.
/// 6: acknowledged file blocks.
/// 7: resume a transfer on a newly authenticated channel.
/// 8: fetch or transcribe an archived voice note from a watched thread.
/// 13: the host lists its bots (`BotMeta`) and which bot owns a thread (`ThreadMeta::bot`).
/// 12: a viewer fetches a file the agent named by path (`ToHost::FetchFile`, `ToViewer::FileData`).
/// 11: hold-to-talk on the phone is recognized by this computer (`ToHost::Dictate`, `ToViewer::Dictation`).
/// 10: the host lists the agent's pending questions (`ThreadMeta::questions`); a viewer answers one (`ToHost::AnswerQuestion`).
/// 9: the host lists its agents (`AgentMeta`); a viewer can switch a thread's agent and name one for a new thread.
pub const VERSION: u32 = 13;
/// The longest message text the host takes from a viewer.
pub const MAX_TEXT: usize = 1024 * 1024;

/// Viewer to host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToHost {
    Voice {thread:String, name:String, transcribe:bool},
    /// A short recording (base64 m4a) to turn into text with the host's speech recognition; answered by `Dictation`.
    Dictate { id: String, data: String },
    /// A file the agent named (as a link or a path) in a message of this thread.
    FetchFile { thread: String, path: String },
    ResumeFiles { id: String },
    StartFiles { id: String, spec: super::attachments::Manifest },
    FileBlock { id: String, offset: u64, data: String },
    AbortFiles { id: String },
    /// The first message: who is controlling.
    Hello { version: u32, name: String },
    /// Start sending this thread's conversation (the whole of it first, then what changes).
    Watch { thread: String },
    Unwatch { thread: String },
    /// A message for the agent, as if typed in that thread.
    Send { thread: String, text: String },
    Attached { thread: String, text: String, items: Vec<super::attachments::Attachment> },
    Cancel { thread: String },
    /// What is typed in the viewer's box for that thread right now (empty: nothing); the host shows it live.
    /// Only sent to a host that said it is version 2 or later.
    Draft { thread: String, text: String },
    /// The answer to a permission request (`option` `None` declines).
    Answer { thread: String, req: String, option: Option<String> },
    /// Picks a mode, model or effort (`kind`: `mode`, `model`, `effort`) for a thread, as the host's own user would.
    Choose { thread: String, kind: String, value: String },
    /// Starts a thread on the host, in that project (none: outside the projects). The host lists it at once,
    /// before it has a message. Only sent to a host that said it is version 3 or later.
    NewThread { project_id: Option<String>, #[serde(default)] agent: Option<String> },
    /// Moves a thread that is not working to another of the host's agents (`AgentMeta::id`).
    SwitchAgent { thread: String, connection: String },
    /// Answers the agent's pending question titled `title` with `text` (an option or free text; empty: skip); none dismisses it.
    AnswerQuestion { thread: String, title: String, text: Option<String> },
    RenameThread { thread: String, title: String },
    DeleteThread { thread: String },
    /// Opens the conversation of one of the host's bots (`BotMeta::id`); the host makes it when the bot has none yet,
    /// and lists it (`BotMeta::thread`). Only sent to a host that said it is version 13 or later.
    OpenBot { bot: String },
}

/// Host to viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToViewer {
    FileAck { id: String, offset: u64, done: bool, error: Option<String> },
    /// The answer to `Hello`: this device's name and its threads.
    Welcome {
        version: u32,
        name: String,
        threads: Vec<ThreadMeta>,
        #[serde(default)]
        projects: Vec<ProjectMeta>,
        #[serde(default)]
        agents: Vec<AgentMeta>,
        #[serde(default)]
        bots: Vec<BotMeta>,
    },
    /// The thread list changed (a thread came, went, was renamed, started or ended a turn).
    Threads {
        threads: Vec<ThreadMeta>,
        #[serde(default)]
        projects: Vec<ProjectMeta>,
        #[serde(default)]
        agents: Vec<AgentMeta>,
        #[serde(default)]
        bots: Vec<BotMeta>,
    },
    /// Part of a watched thread's conversation: its items from `from` on are these, and it is `len` items long
    /// when the parts have all come. See `sync`.
    Items { thread: String, from: usize, len: usize, items: Vec<Item> },
    /// The text of a `Dictate` (or why there is none).
    Dictation { id: String, text: Option<String>, error: Option<String> },
    /// The file of a `FetchFile` (base64), or why it is not sent.
    FileData { thread: String, path: String, data: Option<String>, error: Option<String> },
    /// The host ends the session.
    Bye { reason: String },
}

/// An agent (connection) of the host that a thread can run on. Its address and token stay on the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub agent: String,
}

/// A bot of the host: the face and name a viewer shows for what the bot says, and whether it is working.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotMeta {
    pub id: String,
    pub name: String,
    /// The face, 0 to 19 (see the bot avatar sheet).
    pub avatar: u8,
    /// Any conversation of the bot is answering.
    pub working: bool,
    /// The bot's own conversation to open for it.
    #[serde(default)]
    pub thread: Option<String>,
}

/// A project of the host, as its sidebar lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub pinned: bool,
}

/// What the viewer lists of a thread without having its conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadMeta {
    pub id: String,
    pub title: String,
    /// The name of the project, if the thread belongs to one.
    pub project: Option<String>,
    /// The agent (connection) the thread talks to.
    pub agent: String,
    /// `AgentMeta::id` of the agent the thread runs on.
    #[serde(default)]
    pub connection: String,
    pub live: bool,
    pub busy: bool,
    #[serde(default)]
    pub pending_approvals: usize,
    #[serde(default)]
    pub run_started_ms: Option<u64>,
    #[serde(default)]
    pub queued: usize,
    #[serde(default)]
    pub operation: Option<String>,
    pub connecting: bool,
    /// The project's id on the host (`ProjectMeta::id`).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The thread this one is a sub-thread of.
    #[serde(default)]
    pub parent: Option<String>,
    /// The bot (`BotMeta::id`) this conversation belongs to.
    #[serde(default)]
    pub bot: Option<String>,
    /// The bots (`BotMeta::id`) that work in this conversation now.
    #[serde(default)]
    pub working_bots: Vec<String>,
    /// The git branch the host shows under this thread (only for the thread in front there).
    #[serde(default)]
    pub branch: Option<String>,
    /// What kind of agent it is (for its mark).
    #[serde(default)]
    pub agent_kind: String,
    /// Context window: used and total.
    #[serde(default)]
    pub usage: Option<(u64, u64)>,
    #[serde(default)]
    pub choices: ChoicesMeta,
    /// The agent's guess at the next message, shown in the empty box (only while the thread is idle).
    #[serde(default)]
    pub suggestion: Option<String>,
    /// Questions the agent is waiting on, oldest first (only while the turn runs).
    #[serde(default)]
    pub questions: Vec<QuestionMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionMeta {
    pub title: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoicesMeta {
    pub mode: Option<ChoiceMeta>,
    pub model: Option<ChoiceMeta>,
    pub effort: Option<ChoiceMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceMeta {
    pub current: String,
    /// The session config option it is set through; none: the older `set_mode`/`set_model` methods.
    pub config: Option<String>,
    pub options: Vec<OptionMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionMeta {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub credits: bool,
}

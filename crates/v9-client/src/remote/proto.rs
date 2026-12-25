//! What the two devices say to each other once the encrypted channel is up. One JSON message each.
//!
//! The controlled device is the host: it owns the conversations. The controlling device (the viewer)
//! sees them and gives commands; the host carries them out as if the user had done it on its own screen.

use serde::{Deserialize, Serialize};

use crate::model::Item;

/// 2: the viewer streams what is typed in its box (`ToHost::Draft`).
pub const VERSION: u32 = 2;
/// The longest message text the host takes from a viewer.
pub const MAX_TEXT: usize = 1024 * 1024;

/// Viewer to host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToHost {
    /// The first message: who is controlling.
    Hello { version: u32, name: String },
    /// Start sending this thread's conversation (the whole of it first, then what changes).
    Watch { thread: String },
    Unwatch { thread: String },
    /// A message for the agent, as if typed in that thread.
    Send { thread: String, text: String },
    Cancel { thread: String },
    /// What is typed in the viewer's box for that thread right now (empty: nothing); the host shows it live.
    /// Only sent to a host that said it is version 2 or later.
    Draft { thread: String, text: String },
    /// The answer to a permission request (`option` `None` declines).
    Answer { thread: String, req: String, option: Option<String> },
    /// Picks a mode, model or effort (`kind`: `mode`, `model`, `effort`) for a thread, as the host's own user would.
    Choose { thread: String, kind: String, value: String },
}

/// Host to viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToViewer {
    /// The answer to `Hello`: this device's name and its threads.
    Welcome {
        version: u32,
        name: String,
        threads: Vec<ThreadMeta>,
        #[serde(default)]
        projects: Vec<ProjectMeta>,
    },
    /// The thread list changed (a thread came, went, was renamed, started or ended a turn).
    Threads {
        threads: Vec<ThreadMeta>,
        #[serde(default)]
        projects: Vec<ProjectMeta>,
    },
    /// Part of a watched thread's conversation: its items from `from` on are these, and it is `len` items long
    /// when the parts have all come. See `sync`.
    Items { thread: String, from: usize, len: usize, items: Vec<Item> },
    /// The host ends the session.
    Bye { reason: String },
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
    pub live: bool,
    pub busy: bool,
    pub connecting: bool,
    /// The project's id on the host (`ProjectMeta::id`).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The thread this one is a sub-thread of.
    #[serde(default)]
    pub parent: Option<String>,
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

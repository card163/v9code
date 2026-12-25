//! What the two devices say to each other once the encrypted channel is up. One JSON message each.
//!
//! The controlled device is the host: it owns the conversations. The controlling device (the viewer)
//! sees them and gives commands; the host carries them out as if the user had done it on its own screen.

use serde::{Deserialize, Serialize};

use crate::model::Item;

pub const VERSION: u32 = 1;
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
    /// The answer to a permission request (`option` `None` declines).
    Answer { thread: String, req: String, option: Option<String> },
}

/// Host to viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToViewer {
    /// The answer to `Hello`: this device's name and its threads.
    Welcome { version: u32, name: String, threads: Vec<ThreadMeta> },
    /// The thread list changed (a thread came, went, was renamed, started or ended a turn).
    Threads { threads: Vec<ThreadMeta> },
    /// Part of a watched thread's conversation: its items from `from` on are these, and it is `len` items long
    /// when the parts have all come. See `sync`.
    Items { thread: String, from: usize, len: usize, items: Vec<Item> },
    /// The host ends the session.
    Bye { reason: String },
}

/// What the viewer lists of a thread without having its conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
}

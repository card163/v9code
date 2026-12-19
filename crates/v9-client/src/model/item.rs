//! What a conversation holds: messages, tool calls, plans, permission requests, and the files a turn changed.

use super::*;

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

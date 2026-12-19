//! Events from the backend, addressed to a thread.

use super::*;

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

//! A conversation with an agent, and how threads are written to the state file.

use super::*;

/// The messages of a conversation as plain text, to give a fresh agent session the history.
pub(super) fn transcript(items: &[Item]) -> Option<String> {
    let mut out = String::new();
    for i in items {
        match i {
            Item::User(t) => out.push_str(&format!("User: {}\n\n", crate::runtime::attachments::display(t))),
            Item::Agent(t) => out.push_str(&format!("Assistant: {t}\n\n")),
            _ => {}
        }
    }
    // the latest part matters most: keep the tail of a very long one
    let keep: String = out.chars().rev().take(30_000).collect::<Vec<_>>().into_iter().rev().collect();
    (!keep.trim().is_empty()).then_some(keep.trim_end().to_string())
}

/// How permission requests of a thread's agent are answered: by the user, by a quick risk check, or always yes.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PermPolicy {
    /// Ask the user, unless the agent's own settings do not need to ask.
    #[default]
    Manual,
    /// Weigh the risk of each tool call before it runs: low risk goes through, the rest asks.
    Assisted,
    /// Run every tool call without asking.
    AllowAll,
}

impl PermPolicy {
    pub const ALL: [PermPolicy; 3] = [PermPolicy::Manual, PermPolicy::Assisted, PermPolicy::AllowAll];

    /// Whether a request titled `title` is answered "allow" without asking the user.
    pub fn allows(self, title: &str) -> bool {
        match self {
            PermPolicy::Manual => false,
            PermPolicy::AllowAll => true,
            PermPolicy::Assisted => !is_risky(title),
        }
    }
}

/// A rough risk check of a tool call from its title: reading and searching are low risk; deleting, force
/// pushing, privileged or piped-to-shell commands, and anything that is not plainly a read, are not.
pub fn is_risky(title: &str) -> bool {
    let t = title.to_lowercase();
    const DANGER: [&str; 24] = [
        "rm ", "rm -", "rmdir", "sudo", "su ", "chmod", "chown", "mkfs", "dd ", "kill", "shutdown", "reboot",
        "git push", "git reset", "git clean", "git checkout --", "| sh", "| bash", "curl ", "wget ", "drop ", "delete", "--force", "> /",
    ];
    if DANGER.iter().any(|d| t.contains(d)) {
        return true;
    }
    const SAFE: [&str; 14] = ["read", "view", "list", "search", "grep", "glob", "find", "fetch", "ls", "cat ", "git status", "git diff", "git log", "pwd"];
    !SAFE.iter().any(|s| t.starts_with(s) || t.contains(&format!("`{s}")))
}

/// What the user last picked for the mode, the model and the effort: kept in the state file so that a
/// session that is opened again (a reconnect, a restart) goes on with the same picks, not the agent's defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Chosen {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl Chosen {
    pub fn get(&self, kind: ChoiceKind) -> Option<&str> {
        match kind {
            ChoiceKind::Mode => self.mode.as_deref(),
            ChoiceKind::Model => self.model.as_deref(),
            ChoiceKind::Effort => self.effort.as_deref(),
        }
    }

    pub fn set(&mut self, kind: ChoiceKind, value: &str) {
        let slot = match kind {
            ChoiceKind::Mode => &mut self.mode,
            ChoiceKind::Model => &mut self.model,
            ChoiceKind::Effort => &mut self.effort,
        };
        *slot = Some(value.to_string());
    }
}

/// A thread that lives on another of the user's devices, which this window controls: a copy of it, kept up
/// to date by the other device. Never written to the state file.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteRef {
    /// The other device's id on the platform.
    pub device: String,
    /// The thread's id on that device.
    pub thread: String,
    /// What the other device shows around the thread (where it works, which agent).
    pub view: RemoteView,
}

/// What the footer of the box shows for a copy: the other device's agent, project and branch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteView {
    pub can_edit: bool,
    pub project_id: Option<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
    pub agent: String,
    pub agent_kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Thread {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    /// For a bot's own conversation: the conversation it is working for now (the one that named it with an @).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves: Option<String>,
    /// A conversation a bot wrote into: the bot's own conversation, which gets what came of it when the turn ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_to: Option<String>,
    /// For a bot's own conversation: how many conversation reports it has been given for the task it is on.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounds: u8,
    /// For a bot's own conversation: it has already put something into the conversation it works for (post_reply,
    /// ask_user) during this task, so its closing words are not copied there again.
    #[serde(skip)]
    pub posted: bool,
    /// The bots (ids) that stay in this conversation: after each turn they may chime in, without an @.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub residents: Vec<String>,
    /// For a bot's own conversation: the task it is on is listening in on a conversation, not a request; saying
    /// nothing (PASS) or failing leaves no trace there.
    #[serde(skip)]
    pub watching: bool,
    /// The mode, model and effort the user picked for this thread.
    #[serde(default)]
    pub chosen: Chosen,
    /// How permission requests of this thread are answered.
    #[serde(default)]
    pub perm: PermPolicy,
    /// The thread behind the start page: its agent runs so that the modes and models are there, it is not
    /// listed, and it is dropped when left without a message. The first message makes it an ordinary thread.
    #[serde(default)]
    pub start: bool,
    /// A controlling device asked for this start thread: it is listed to that device, which can write in it.
    #[serde(skip)]
    pub offered: bool,
    pub title: String,
    /// The title was given (by the agent that opened this thread) and stays: the title the agent's
    /// side session makes up after a turn does not replace it.
    #[serde(default)]
    pub title_given: bool,
    pub project: Option<String>,
    /// The thread whose agent opened this one as a sub-thread for part of a bigger task; it is
    /// listed under that thread and goes when that thread goes.
    #[serde(default)]
    pub parent: Option<String>,
    pub connection: String,
    pub items: Vec<Item>,
    #[serde(default)]
    pub last_message_at: u64,
    #[serde(default)]
    pub unread_replies: usize,
    /// Set for a copy of a thread of another device (see [`RemoteRef`]); such a thread is not saved.
    #[serde(skip)]
    pub remote: Option<RemoteRef>,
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
    /// The logical session and its pending RPCs still exist during a network outage.
    #[serde(skip)]
    pub recovering: bool,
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
    /// Not persisted: the title was asked for when the first message went out (so it is not asked
    /// for again after the turn), and whether that ask still waits for the agent to connect.
    #[serde(skip)]
    pub title_asked: bool,
    #[serde(skip)]
    pub title_pending: bool,
    /// Not persisted: this thread as JSON, kept so that saving only writes out again the threads
    /// that changed. Cleared whenever the thread is borrowed for writing (see [`State::thread_mut`]).
    #[serde(skip)]
    pub(super) saved: Saved,
}

/// A thread's JSON for the state file, worked out once per change. Copies start empty, and two
/// threads are equal whatever they have cached.
#[derive(Default)]
pub(super) struct Saved(std::sync::Mutex<Option<std::sync::Arc<Box<serde_json::value::RawValue>>>>);

impl Thread {
    pub fn record_message_time(&mut self) {
        self.last_message_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    }

    /// The copy of a thread of another device.
    pub fn copy_of(id: String, device: &str, thread: &str) -> Thread {
        Thread { id, remote: Some(RemoteRef { device: device.into(), thread: thread.into(), view: RemoteView::default() }), ..Default::default() }
    }

    /// Everything of the conversation after the last message of the user (what the agent said in
    /// the turn that is running or has just ended).
    fn since_last_user(&self) -> &[Item] {
        let from = self.items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |n| n + 1);
        &self.items[from..]
    }

    /// What the agent said in the last turn, its messages one after the other.
    pub fn last_reply(&self) -> String {
        let said: Vec<&str> = self.since_last_user().iter().filter_map(|i| if let Item::Agent(t) = i { Some(t.as_str()) } else { None }).collect();
        said.join("\n\n")
    }

    /// The last problem noted in the last turn (a failed start, a closed connection), if any.
    pub fn last_failure(&self) -> Option<&str> {
        self.since_last_user().iter().rev().find_map(|i| if let Item::Notice(t) = i { Some(t.as_str()).filter(|t| !t.starts_with("ℹ ")) } else { None })
    }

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
    pub(super) fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn get(&self, thread: &Thread) -> Result<std::sync::Arc<Box<serde_json::value::RawValue>>, serde_json::Error> {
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
pub(super) fn serialize_threads<S: serde::Serializer>(threads: &[Thread], s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::{Error, SerializeSeq};
    // copies of the threads of other devices are not this computer's conversations
    let own: Vec<&Thread> = threads.iter().filter(|t| t.remote.is_none()).collect();
    let mut seq = s.serialize_seq(Some(own.len()))?;
    for t in own {
        let json = t.saved.get(t).map_err(S::Error::custom)?;
        seq.serialize_element(&**json)?;
    }
    seq.end()
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

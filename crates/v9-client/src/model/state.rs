//! Everything the client remembers, and the changes the user makes to it.

use super::*;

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

    /// Replaces what the agent's session remembers with `summary`: the session is dropped and the
    /// next one starts from the summary. The conversation stays on screen.
    pub fn compact_to(&mut self, thread: &str, summary: &str) -> bool {
        let Some(t) = self.thread_mut(thread) else { return false };
        if t.busy || summary.trim().is_empty() {
            return false;
        }
        t.carry = Some(format!("Summary of the earlier conversation:\n\n{}", summary.trim()));
        t.items.push(Item::Notice("Context compacted. The next message continues from a summary.".into()));
        t.session = None;
        t.live = false;
        t.term_starting = false;
        t.connecting = false;
        t.suggestion = None;
        true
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
}

pub(super) fn title_from(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(48).collect();
    if line.chars().count() > 48 {
        out.push('…');
    }
    if out.is_empty() { "New thread".into() } else { out }
}

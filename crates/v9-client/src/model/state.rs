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

/// What the code editor shows; all on unless switched off in Settings.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct EditorOpts {
    #[serde(default = "yes")]
    pub minimap: bool,
    #[serde(default = "yes")]
    pub sticky_scroll: bool,
    #[serde(default = "yes")]
    pub indent_guides: bool,
    #[serde(default = "yes")]
    pub bracket_colours: bool,
    /// Font size of the code, in points.
    #[serde(default = "font_size")]
    pub font_size: f32,
    /// Line height in points; 0 follows the font size.
    #[serde(default)]
    pub line_height: f32,
}

fn font_size() -> f32 {
    14.0
}

impl Default for EditorOpts {
    fn default() -> Self {
        EditorOpts { minimap: true, sticky_scroll: true, indent_guides: true, bracket_colours: true, font_size: font_size(), line_height: 0.0 }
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
    /// The threads that have a tab in the top bar of the chat view, in the order they were opened. A tab is
    /// only a shortcut: closing it leaves the thread in the list.
    #[serde(default)]
    pub thread_tabs: Vec<String>,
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
    /// The account quota each connection's agent last reported.
    #[serde(default)]
    pub limits: Vec<(String, Vec<QuotaWindow>)>,
    /// Tokens taken in per day, `(days since 1970 in local time, tokens)`, the last 30 days.
    #[serde(default)]
    pub daily: Vec<(u64, u64)>,
    /// The window shows the code editor instead of the chat.
    #[serde(default)]
    pub code_mode: bool,
    /// The blocks left folded in files of the code editor, per path, the files used last at the end: each
    /// fold is the line it opens on and a fingerprint of that line's text, so a file that changed
    /// since is not folded in the wrong place.
    #[serde(default)]
    pub code_folds: Vec<(String, Vec<(u32, u64)>)>,
    /// The files open in the code editor, each with its caret (a character offset), which one is in
    /// front, and whether a file (not the conversation) was showing.
    #[serde(default)]
    pub code_tabs: Vec<(String, usize)>,
    #[serde(default)]
    pub code_active: usize,
    /// How far each of those files is scrolled, in pixels.
    #[serde(default)]
    pub code_scroll: Vec<f32>,
    #[serde(default)]
    pub code_front: bool,
    #[serde(default)]
    pub editor: EditorOpts,
    /// The editor's font family list, as VS Code's `editor.fontFamily`; empty is the default monospace font.
    #[serde(default)]
    pub editor_font: String,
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
    /// Skills the user switched on or off, by the real path of the skill's folder (see `skills`).
    #[serde(default)]
    pub skills_choices: Vec<(String, bool)>,
    /// Who the user said a skill is for ("all", "claude" or "codex"), by the same path, where it is not what the skill's place says.
    #[serde(default)]
    pub skills_audiences: Vec<(String, String)>,
    /// The connection (agent) of the thread the user last started or switched to: new threads begin with it.
    #[serde(default)]
    pub last_agent: Option<String>,
    /// The mode, model and effort last picked on each connection: a new thread begins with them.
    #[serde(default)]
    pub agent_picks: Vec<(String, Chosen)>,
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

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The user picked `value` for `kind` in a thread: kept for that thread and for new threads on its connection.
    pub fn remember_choice(&mut self, thread: &str, kind: ChoiceKind, value: &str) {
        let Some(t) = self.thread_mut(thread) else { return };
        t.chosen.set(kind, value);
        let connection = t.connection.clone();
        match self.agent_picks.iter_mut().find(|(c, _)| *c == connection) {
            Some((_, picks)) => picks.set(kind, value),
            None => {
                let mut picks = Chosen::default();
                picks.set(kind, value);
                self.agent_picks.push((connection, picks));
            }
        }
    }

    /// What a thread's agent is put back to once its session is open: the thread's own picks and, for what it
    /// has none of (a new thread, or an older one opened for the first time), what was last picked on its connection.
    pub fn wanted_choices(&self, thread: &str) -> Chosen {
        let Some(t) = self.thread(thread) else { return Chosen::default() };
        let mut want = t.chosen.clone();
        if let Some((_, picks)) = self.agent_picks.iter().find(|(c, _)| *c == t.connection) {
            want.mode = want.mode.or_else(|| picks.mode.clone());
            want.model = want.model.or_else(|| picks.model.clone());
            want.effort = want.effort.or_else(|| picks.effort.clone());
        }
        want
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

    /// The thread of the start page (see `Thread::start`), on screen.
    pub fn new_start_thread(&mut self, connection: &str, project: Option<&str>) -> String {
        let id = self.new_thread(connection, project);
        if let Some(t) = self.thread_mut(&id) {
            t.start = true;
        }
        id
    }

    /// Keeps the tabs in line with the threads: tabs of threads that are gone drop out (the thread of the
    /// start page has none yet), and the thread on screen has one. Returns whether anything changed.
    pub fn tend_thread_tabs(&mut self) -> bool {
        let before = self.thread_tabs.len();
        let threads = &self.threads;
        self.thread_tabs.retain(|id| threads.iter().any(|t| t.id == *id && !t.start));
        let mut changed = self.thread_tabs.len() != before;
        if let Some(id) = self.selected.clone() {
            if self.thread(&id).is_some_and(|t| !t.start) && !self.thread_tabs.contains(&id) {
                self.thread_tabs.push(id);
                changed = true;
            }
        }
        changed
    }

    /// Takes a thread's tab away; the thread stays. When it was the thread on screen, the neighbour tab's
    /// thread (the next, else the previous) is returned to be shown, and with no tab left nothing is selected
    /// (the start page then comes up).
    pub fn close_thread_tab(&mut self, id: &str) -> Option<String> {
        let at = self.thread_tabs.iter().position(|t| t == id)?;
        self.thread_tabs.remove(at);
        if self.selected.as_deref() != Some(id) {
            return None;
        }
        let next = self.thread_tabs.get(at).or_else(|| at.checked_sub(1).and_then(|p| self.thread_tabs.get(p))).cloned();
        if next.is_none() {
            self.selected = None;
        }
        next
    }

    pub fn delete_thread(&mut self, id: &str) {
        // its sub-threads go with it
        self.threads.retain(|t| t.id != id && t.parent.as_deref() != Some(id));
        if self.selected.as_deref() == Some(id) {
            self.selected = self.threads.last().map(|t| t.id.clone());
        }
    }

    /// A sub-thread of `parent`, in its project and on its connection (or on `connection`), left to
    /// the caller to start; the thread on screen stays what it was.
    pub fn new_child_thread(&mut self, parent: &str, title: &str, connection: Option<&str>) -> Option<String> {
        let p = self.thread(parent)?;
        let (project, parent_connection) = (p.project.clone(), p.connection.clone());
        let selected = self.selected.clone();
        let id = self.new_thread(connection.unwrap_or(&parent_connection), project.as_deref());
        self.selected = selected;
        let t = self.thread_mut(&id)?;
        t.parent = Some(parent.to_string());
        if !title.is_empty() {
            t.title = title.to_string();
            t.title_given = true;
        }
        Some(id)
    }

    /// The sub-threads of a thread, oldest first.
    pub fn children_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Thread> {
        self.threads.iter().filter(move |t| t.parent.as_deref() == Some(id))
    }

    pub fn delete_connection(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
        self.limits.retain(|(connection, _)| connection != id);
        self.agent_picks.retain(|(c, _)| c != id);
        if self.last_agent.as_deref() == Some(id) {
            self.last_agent = None;
        }
        self.threads.retain(|t| t.connection != id);
        let alive: Vec<String> = self.threads.iter().map(|t| t.id.clone()).collect();
        self.threads.retain(|t| t.parent.as_ref().is_none_or(|p| alive.contains(p)));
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
        // another agent offers other models
        t.chosen = Default::default();
        t.suggestion = None;
        self.last_agent = Some(connection.to_string());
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
    /// An interrupted turn goes on after a reconnect: the thread is busy again, but nothing is added to the
    /// conversation and the turn keeps its start, so what the agent does next follows what was already shown.
    pub fn resume_turn(&mut self, thread: &str) {
        let Some(t) = self.thread_mut(thread) else { return };
        t.suggestion = None;
        t.busy = true;
        t.turn_started.get_or_insert_with(std::time::Instant::now);
    }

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

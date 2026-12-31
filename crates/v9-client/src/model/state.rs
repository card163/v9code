//! Everything the client remembers, and the changes the user makes to it.

use super::*;

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bot {
    #[serde(default = "new_id")]
    pub id: String,
    #[serde(default)]
    pub last_thread: Option<String>,
    pub name: String,
    pub instructions: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub avatar: u8,
}

impl Default for Bot {
    fn default() -> Self {
        Self { id: new_id(), last_thread: None, name: String::new(), instructions: String::new(), model: None, connection: None, avatar: 0 }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct DmBot {
    /// The team member whose private chat the bot helps with.
    pub peer: u64,
    pub bot: String,
    /// It sends the answers itself (labelled as a bot's); otherwise it only leaves a draft in the box.
    #[serde(default)]
    pub auto: bool,
}

/// What the user knows a team member as: a remark and other names (so that "Z.pefei" finds the person).
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContactNote {
    pub user: u64,
    #[serde(default)]
    pub remark: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// The bot that helps with the comments of the team issues the user takes part in.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct IssueBot {
    pub bot: String,
    /// It comments itself (labelled as a bot's); otherwise it only leaves a draft in the comment box.
    #[serde(default)]
    pub auto: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bots {
    pub profiles: Vec<Bot>,
    pub selected: usize,
    pub enabled: bool,
}

fn read_bots<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Bots, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Multiple(Bots),
        Single { name: String, instructions: String, enabled: bool },
    }
    Ok(match Saved::deserialize(deserializer)? {
        Saved::Multiple(bots) => bots,
        Saved::Single { name, instructions, enabled } => {
            if name.is_empty() && instructions.is_empty() {
                Bots::default()
            } else {
                Bots { profiles: vec![Bot { name, instructions, ..Default::default() }], selected: 0, enabled }
            }
        }
    })
}

impl Bots {
    pub fn active(&self) -> Option<&Bot> {
        self.profiles.get(self.selected).filter(|bot| {
            self.enabled && !bot.name.trim().is_empty() && !bot.instructions.trim().is_empty()
        })
    }

    pub fn without_empty_drafts(mut self) -> Self {
        let keep = |bot: &Bot| !bot.name.trim().is_empty() || !bot.instructions.trim().is_empty();
        self.selected = self.profiles.iter().take(self.selected).filter(|bot| keep(bot)).count();
        self.profiles.retain(keep);
        self.selected = self.selected.min(self.profiles.len().saturating_sub(1));
        self
    }

    pub fn remove_selected(&mut self) {
        if self.selected < self.profiles.len() {
            self.profiles.remove(self.selected);
            self.selected = self.selected.min(self.profiles.len().saturating_sub(1));
            self.enabled = false;
        }
    }

}

impl Bot {
    /// What follows the @ to address this bot: its name without spaces.
    pub fn mention(&self) -> String {
        self.name.split_whitespace().collect()
    }
    pub fn prompt(&self, text: String) -> String {
        let bot = self;
        if text.trim_start().starts_with('/') {
            return text;
        }
        format!("Your name is {}. Follow these role instructions:\n{}\n\nYou are inside V9 Code and can operate it through your `app` tool (call op \"list\"). When the user names a person to write to, look them up first with the app op find_person (the address book of the app: it knows remarks and aliases and forgives spelling), then use dm_send or dm_draft with the id it gives; try other directories only when it finds nobody, and when it finds nobody or several, ask the user.\n\nUser message:\n{text}", bot.name.trim(), bot.instructions.trim())
    }
}

impl State {
    /// A first run: the agent permissions in Settings start on.
    pub fn fresh() -> State {
        State { agent_terminal: true, agent_app: true, agent_http: true, browser_visible: true, ..Default::default() }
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
    #[serde(serialize_with = "crate::store::serialize_connections")]
    pub connections: Vec<Connection>,
    pub projects: Vec<Project>,
    #[serde(serialize_with = "serialize_threads")]
    pub threads: Vec<Thread>,
    pub selected: Option<String>,
    #[serde(default)]
    pub last_plain_thread: Option<String>,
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
    /// The Whisper model picked in Settings (`voice::MODELS` id); "" the best one on disk.
    #[serde(default)]
    pub voice_model: String,
    /// Dictation records only while the microphone button is held down.
    #[serde(default)]
    pub voice_hold: bool,
    /// No sound with the notifications of team messages, team news and bots.
    #[serde(default)]
    pub mute_sounds: bool,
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
    /// The agent's browser opens as a real Chrome window (the installed Google Chrome) instead of running headless.
    #[serde(default = "yes")]
    pub browser_visible: bool,
    #[serde(default, deserialize_with = "read_bots")]
    pub bot: Bots,
    /// Bots that help with private chats with team members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dm_bots: Vec<DmBot>,
    /// Remarks and other names of team members (the address book).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contact_notes: Vec<ContactNote>,
    /// The "Teams" group of the sidebar is folded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teams_folded: bool,
    /// The bot that helps with team issue comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_bot: Option<IssueBot>,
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

    pub fn active_bot_id(&self) -> Option<&str> {
        self.bot.active().map(|b| b.id.as_str())
    }

    pub fn visible_thread(&self, t: &Thread) -> bool {
        t.bot_id.as_deref() == self.active_bot_id()
    }

    /// The bots that took part in a conversation, as (name, avatar, working): its own bot, those the user
    /// named with an @, and those that put a message in. A bot works while any of its conversations does.
    pub fn bot_participants(&self, thread: &str) -> Vec<(String, u8, bool, String)> {
        let Some(t) = self.thread(thread) else { return Vec::new() };
        self.bot.profiles.iter().filter(|b| {
            let (name, token) = (b.name.trim(), b.mention());
            if name.is_empty() {
                return false;
            }
            t.bot_id.as_deref() == Some(b.id.as_str()) || t.residents.contains(&b.id) || t.items.iter().any(|i| match i {
                Item::User(x) if crate::runtime::attachments::bot_of(x).is_some_and(|(n, _)| n == name) => true,
                Item::User(x) => x.split_whitespace().any(|w| w.strip_prefix('@').is_some_and(|w| w.trim_end_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case(&token))),
                Item::Agent(x) => x.trim_start().strip_prefix("**").and_then(|r| r.split_once("**")).is_some_and(|(n, _)| n.trim() == name),
                _ => false,
            })
        }).map(|b| (b.name.trim().to_string(), b.avatar, self.bot_working_in(thread, &b.id), b.id.clone())).collect()
    }

    /// Whether a bot works in this conversation now, not just somewhere: the conversation is answering a prompt the bot
    /// wrote into it, or the bot's own conversation is busy with a task that came from this one.
    pub fn bot_working_in(&self, thread: &str, bot: &str) -> bool {
        let Some(t) = self.thread(thread) else { return false };
        let name = self.bot.profiles.iter().find(|b| b.id == bot).map(|b| b.name.trim()).unwrap_or_default();
        let wrote_last = t.items.iter().rev().find_map(|i| if let Item::User(s) = i { Some(crate::runtime::attachments::bot_of(s).is_some_and(|(n, _)| n == name)) } else { None }).unwrap_or(false);
        (wrote_last && (t.busy || t.connecting))
            || self.threads.iter().any(|b| b.bot_id.as_deref() == Some(bot) && b.serves.as_deref() == Some(thread) && (b.busy || b.connecting))
    }

    pub fn thread_bot(&self, id: &str) -> Option<&Bot> {
        let owner = self.thread(id)?.bot_id.as_deref()?;
        self.bot.profiles.iter().find(|b| b.id == owner)
    }

    pub fn bot_model_for_thread(&self, id: &str) -> Option<&str> {
        let bot = self.thread_bot(id)?;
        if let Some(connection) = &bot.connection {
            if self.thread(id)?.connection != *connection {
                return None;
            }
        }
        bot.model.as_deref()
    }

    pub fn history_selection(&self) -> Option<String> {
        let last = match self.bot.active() {
            Some(bot) => bot.last_thread.as_ref(),
            None => self.last_plain_thread.as_ref(),
        };
        let eligible = |t: &&Thread| self.visible_thread(t) && !t.start && t.remote.is_none();
        last.and_then(|id| self.thread(id)).filter(eligible)
            .or_else(|| self.threads.iter().rev().find(eligible)).map(|t| t.id.clone())
    }

    pub fn replace_bots(&mut self, mut bots: Bots) {
        let old = self.active_bot_id().map(str::to_owned);
        let changed = old.as_deref() != bots.active().map(|b| b.id.as_str());
        if changed {
            let last = self.selected.as_deref().and_then(|id| self.thread(id))
                .filter(|t| t.remote.is_none() && !t.start && self.visible_thread(t)).map(|t| t.id.clone());
            if let Some(id) = old {
                if let Some(bot) = bots.profiles.iter_mut().find(|b| b.id == id) {
                    bot.last_thread = last;
                }
            } else {
                self.last_plain_thread = last;
            }
        }
        // Keep conversations accessible after deleting a profile.
        for t in &mut self.threads {
            if t.bot_id.as_ref().is_some_and(|id| !bots.profiles.iter().any(|b| &b.id == id)) {
                t.saved.clear();
                t.bot_id = None;
            }
        }
        self.bot = bots;
        if changed {
            self.selected = self.history_selection();
        }
    }

    pub fn new_thread(&mut self, connection: &str, project: Option<&str>) -> String {
        let id = new_id();
        self.threads.push(Thread {
            id: id.clone(),
            bot_id: self.active_bot_id().map(str::to_owned),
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
        let next = self.thread_tabs[at..].iter().chain(self.thread_tabs[..at].iter().rev())
            .find(|id| self.thread(id).is_some_and(|t| self.visible_thread(t))).cloned();
        if next.is_none() {
            self.selected = None;
        }
        next
    }

    pub fn delete_thread(&mut self, id: &str) {
        // its sub-threads go with it
        self.threads.retain(|t| t.id != id && t.parent.as_deref() != Some(id));
        if self.selected.as_deref().is_some_and(|s| self.thread(s).is_none()) {
            self.selected = self.history_selection();
        }
    }

    /// A sub-thread of `parent`, in its project and on its connection (or on `connection`), left to
    /// the caller to start; the thread on screen stays what it was.
    pub fn new_child_thread(&mut self, parent: &str, title: &str, connection: Option<&str>) -> Option<String> {
        let p = self.thread(parent)?;
        let owner = p.bot_id.clone();
        let (project, parent_connection) = (p.project.clone(), p.connection.clone());
        let selected = self.selected.clone();
        let id = self.new_thread(connection.unwrap_or(&parent_connection), project.as_deref());
        self.selected = selected;
        let t = self.thread_mut(&id)?;
        t.bot_id = owner;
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
            self.selected = self.history_selection();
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
        let owner = t.bot_id.clone();
        let items: Vec<Item> = t.items.get(..=index)?.to_vec();
        let (title, connection, project) = (format!("{} (fork)", t.title), t.connection.clone(), t.project.clone());
        let id = self.new_thread(&connection, project.as_deref());
        let nt = self.thread_mut(&id)?;
        nt.bot_id = owner;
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
        if !t.title_given && t.items.iter().all(|i| !matches!(i, Item::User(_))) {
            t.title = title_from(crate::runtime::attachments::bot_of(text).map_or(text, |(_, rest)| rest));
        }
        t.record_message_time();
        t.items.push(Item::User(text.to_string()));
        t.suggestion = None;
        t.busy = true;
        t.turn_started = Some(std::time::Instant::now());
    }
}

pub fn title_from(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(48).collect();
    if line.chars().count() > 48 {
        out.push('…');
    }
    if out.is_empty() { "New thread".into() } else { out }
}

impl State {
    /// The conversation to show when a bot is opened: the one it last had on screen, else its latest.
    pub fn bot_thread(&self, bot: &str) -> Option<String> {
        let eligible = |t: &&Thread| !t.start && t.remote.is_none() && t.parent.is_none() && t.bot_id.as_deref() == Some(bot);
        self.bot.profiles.iter().find(|b| b.id == bot).and_then(|b| b.last_thread.as_ref()).and_then(|id| self.thread(id)).filter(eligible)
            .or_else(|| self.threads.iter().rev().find(eligible)).map(|t| t.id.clone())
    }
}

impl State {
    /// A line on what a bot did in this conversation, from this conversation alone (every one has its own):
    /// - the bot wrote a prompt into it: the answer that came after it, else the prompt;
    /// - the bot put a reply into it: that reply;
    /// - the user only named it with an @: that message.
    ///
    /// Empty when there is nothing of the bot here.
    pub fn bot_brief(&self, thread: &str, bot: &str) -> String {
        let first = |s: &str| -> String {
            let plain = crate::runtime::attachments::display(s);
            plain.lines().map(|l| l.trim().trim_matches('*').trim()).find(|l| !l.is_empty()).unwrap_or("").to_string()
        };
        let (Some(b), Some(t)) = (self.bot.profiles.iter().find(|b| b.id == bot), self.thread(thread)) else { return String::new() };
        let (name, token) = (b.name.trim(), b.mention());
        let written = |i: &Item| match i {
            Item::User(s) => crate::runtime::attachments::bot_of(s).is_some_and(|(n, _)| n == name),
            Item::Agent(s) => s.trim_start().strip_prefix("**").and_then(|r| r.split_once("**")).is_some_and(|(n, _)| n.trim() == name),
            _ => false,
        };
        if let Some(at) = t.items.iter().rposition(written) {
            return match &t.items[at] {
                // a prompt: what came of it, if anything did
                Item::User(s) => t.items[at + 1..].iter().rev().find_map(|i| if let Item::Agent(a) = i { Some(first(a)) } else { None }).filter(|l| !l.is_empty())
                    .unwrap_or_else(|| first(crate::runtime::attachments::bot_of(s).map_or(s.as_str(), |(_, rest)| rest))),
                Item::Agent(s) => first(s.trim_start().strip_prefix("**").and_then(|r| r.split_once("**")).map_or(s.as_str(), |(_, rest)| rest)),
                _ => String::new(),
            };
        }
        t.items.iter().rev().find_map(|i| match i {
            Item::User(s) if crate::runtime::attachments::bot_of(s).is_none() && s.split_whitespace().any(|w| w.strip_prefix('@').is_some_and(|w| w.trim_end_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case(&token))) => Some(first(s)),
            _ => None,
        }).unwrap_or_default()
    }
}

#[cfg(test)]
mod bot_tests {
    use super::*;

    #[test]
    fn local_bot_roundtrip() {
        let mut old = serde_json::to_value(State::fresh()).unwrap();
        old.as_object_mut().unwrap().remove("bot");
        let mut client: State = serde_json::from_value(old).unwrap();
        assert!(!client.bot.enabled);
        let mut legacy = serde_json::to_value(State::fresh()).unwrap();
        legacy["bot"] = serde_json::json!({"name":"Atlas","instructions":"Translate","enabled":true});
        client = serde_json::from_value(legacy).unwrap();
        assert_eq!(client.bot.active().unwrap().name, "Atlas");
        client.bot.profiles.push(Bot { name: "Nova".into(), instructions: "Be brief".into(), model: Some("nova-model".into()), ..Default::default() });
        client.bot.profiles.insert(1, Bot::default());
        client.bot.selected = 2;
        client.bot = client.bot.without_empty_drafts();
        assert_eq!(client.bot.selected, 1);
        let saved: State = serde_json::from_slice(&serde_json::to_vec(&client).unwrap()).unwrap();
        let prompt = saved.bot.active().unwrap().prompt("Hello".into());
        assert!(prompt.contains("Nova") && prompt.contains("Be brief") && prompt.ends_with("Hello"));
        assert_eq!(saved.bot.active().unwrap().prompt("/compact".into()), "/compact");
        assert!(!prompt.contains("Translate"));
        assert_eq!(saved.bot.profiles.len(), 2);
        assert_eq!(saved.bot.active().unwrap().model.as_deref(), Some("nova-model"));
        assert_eq!(saved.bot.profiles[0].model, None);
        client.bot.remove_selected();
        assert!(client.bot.active().is_none());
        client.bot.enabled = true;
        assert_eq!(client.bot.active().unwrap().name, "Atlas");
        client.bot.remove_selected();
        assert!(client.bot.profiles.is_empty());
        assert!(client.bot.active().is_none());
        assert!(!State::fresh().bot.enabled);
    }
}

//! Background CLI operations shared by the desktop controls and interval scheduler.
use crate::cli_store::{self, Incoming};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

/// Which of the two CLI pages is showing.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Plugins,
    Scheduler,
}

/// What a DingTalk monitor listens to (`dws event +listen-im --kind`).
pub const KINDS: [(&str, &str); 3] = [("all-direct", "Private messages"), ("at-me", "Group messages that @ me"), ("all-group", "All group messages")];

/// How long a listener may stay without any output before the watchdog restarts it.
const SILENCE: Duration = Duration::from_secs(600);

/// One line in `~/.v9/logs/dingtalk-watch.log`, so that a drop-out can be traced afterwards.
fn watch_log(msg: &str) {
    use std::io::Write;
    let Some(home) = std::env::var_os("HOME") else { return };
    let dir = std::path::Path::new(&home).join(".v9/logs");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("dingtalk-watch.log")) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{secs} {msg}");
    }
}

/// The resident DingTalk message monitor: a `dws event` child whose NDJSON lines go into SQLite and to the UI.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    pub status: Arc<Mutex<String>>,
    /// More streams started together with this one (one `dws event` process listens to one kind).
    parts: Vec<Watcher>,
}
impl Watcher {
    fn start(executable: String, target: Vec<String>, tx: mpsc::Sender<Incoming>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Default::default();
        let status = Arc::new(Mutex::new(String::from("Starting")));
        let (s, c, st) = (stop.clone(), child.clone(), status.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                let spawned = Command::new(&executable)
                    .args(["event", "+listen-im"])
                    .args(&target)
                    .args(["-f", "ndjson", "--yes"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();
                match spawned {
                    Ok(mut ch) => {
                        let out = ch.stdout.take();
                        let err = ch.stderr.take();
                        *c.lock().unwrap() = Some(ch);
                        *st.lock().unwrap() = "Listening".into();
                        // watchdog: a stream that went half-open keeps the process alive but delivers nothing, and the
                        // read below would block for ever. Any output counts as a sign of life; after SILENCE without one
                        // the child is stopped and the loop below connects again.
                        let last = Arc::new(Mutex::new(std::time::Instant::now()));
                        let done = Arc::new(AtomicBool::new(false));
                        {
                            let (last, done, c, s) = (last.clone(), done.clone(), c.clone(), s.clone());
                            let label = target.join(" ");
                            std::thread::spawn(move || {
                                while !done.load(Ordering::SeqCst) && !s.load(Ordering::SeqCst) {
                                    std::thread::sleep(Duration::from_secs(5));
                                    let quiet = last.lock().unwrap().elapsed();
                                    if quiet < SILENCE || done.load(Ordering::SeqCst) {
                                        continue;
                                    }
                                    watch_log(&format!("[{label}] no output for {}s: restarting the listener", quiet.as_secs()));
                                    if let Some(ch) = c.lock().unwrap().as_mut() {
                                        #[cfg(unix)]
                                        let _ = Command::new("kill").arg(ch.id().to_string()).status();
                                        #[cfg(not(unix))]
                                        let _ = ch.kill();
                                    }
                                    // it did not obey the polite stop: force it
                                    for _ in 0..100 {
                                        if done.load(Ordering::SeqCst) {
                                            return;
                                        }
                                        std::thread::sleep(Duration::from_millis(100));
                                    }
                                    if let Some(ch) = c.lock().unwrap().as_mut() {
                                        let _ = ch.kill();
                                    }
                                    return;
                                }
                            });
                        }
                        if let Some(err) = err {
                            let st = st.clone();
                            let last = last.clone();
                            std::thread::spawn(move || {
                                for line in BufReader::new(err).lines().map_while(Result::ok) {
                                    *last.lock().unwrap() = std::time::Instant::now();
                                    let line = line.trim().to_string();
                                    if !line.is_empty() && !line.contains("[event] ready") {
                                        *st.lock().unwrap() = line.chars().take(200).collect();
                                    }
                                }
                            });
                        }
                        if let Some(out) = out {
                            for line in BufReader::new(out).lines().map_while(Result::ok) {
                                *last.lock().unwrap() = std::time::Instant::now();
                                if let Some(mut m) = crate::cli_store::parse_dingtalk(&line) {
                                    // read at each message, so a change of the choice counts at once
                                    let scope = cli_store::Scope::load();
                                    if !scope.allows(&m) {
                                        continue;
                                    }
                                    // the streams of single groups do not tell who is @ mentioned, and a name typed as plain text
                                    // is no mention for DingTalk either: the user's own name after an @ counts
                                    if !m.direct && !m.mentioned {
                                        if let Some(me) = cli_store::get_setting("dingtalk.me_name").filter(|n| !n.is_empty()) {
                                            m.mentioned = m.content.contains(&format!("@{me}"));
                                        }
                                    }
                                    // a group's own stream does not carry its title: the name the user ticked stands in
                                    if !m.direct && (m.conversation.is_empty() || m.conversation == m.chat_id) {
                                        if let Some((_, name)) = scope.groups.iter().find(|(id, _)| *id == m.chat_id) {
                                            m.conversation = name.clone();
                                        }
                                    }
                                    if let Some(id) = cli_store::insert(&m) {
                                        m.id = id;
                                        if tx.send(m).is_err() {
                                            done.store(true, Ordering::SeqCst);
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(mut ch) = c.lock().unwrap().take() {
                            let _ = ch.wait();
                        }
                        done.store(true, Ordering::SeqCst);
                        watch_log(&format!("[{}] listener ended; reconnecting", target.join(" ")));
                    }
                    Err(e) => *st.lock().unwrap() = e.to_string(),
                }
                // the stream ended: connect again after a pause, unless the user stopped it
                for _ in 0..100 {
                    if s.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self { stop, child, status, parts: Vec::new() }
    }
    /// Nothing to listen to for now (the groups come as streams of their own).
    fn idle() -> Self {
        Self { stop: Arc::new(AtomicBool::new(true)), child: Default::default(), status: Arc::new(Mutex::new("Listening".into())), parts: Vec::new() }
    }
    /// One stream per kind.
    fn start_kinds(executable: String, kinds: &[String], tx: mpsc::Sender<Incoming>) -> Self {
        if kinds.is_empty() {
            return Self::idle();
        }
        let mut all: Vec<Watcher> = kinds.iter().map(|k| Watcher::start(executable.clone(), vec!["--kind".into(), k.clone()], tx.clone())).collect();
        let mut first = all.remove(0);
        first.parts = all;
        first
    }
    /// The first problem any stream reports, else "Listening".
    pub fn state(&self) -> String {
        std::iter::once(self).chain(self.parts.iter()).map(|w| w.status.lock().unwrap().clone()).find(|s| s != "Listening").unwrap_or_else(|| "Listening".into())
    }
    fn stop(&self) {
        for part in &self.parts {
            part.stop();
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(ch) = self.child.lock().unwrap().as_mut() {
            // dws wants a polite stop so that it cancels its subscription
            #[cfg(unix)]
            let _ = Command::new("kill").arg(ch.id().to_string()).status();
            #[cfg(not(unix))]
            let _ = ch.kill();
        }
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}
#[derive(Default)]
pub struct Snapshot {
    pub registry: serde_json::Value,
    pub output: String,
}
pub struct Manager {
    pub open: bool,
    pub snapshot: Snapshot,
    pub selected: String,
    pub adding: bool,
    /// The brand picked on the add page.
    pub pick: Option<crate::icons::Brand>,
    /// The installation started from the add page, and the id to register once it has worked.
    pub install: Option<crate::cli_install::Install>,
    pub install_register: Option<String>,
    pub marks: std::collections::HashMap<&'static str, Option<eframe::egui::TextureHandle>>,
    pub new_id: String,
    /// The keyword typed on the Xiaohongshu page.
    pub xhs_query: String,
    pub new_exec: String,
    pub plugin: String,
    pub executable: String,
    pub arguments: String,
    pub task: String,
    pub interval: u64,
    pub interval_value: u64,
    pub interval_unit: usize,
    pub backlog_pending: bool,
    pub error: String,
    watch_wanted: bool,
    pub view: View,
    /// The scheduler page's selection: a task id, or "" for the DingTalk monitor.
    pub sched_sel: String,
    pub sched_new: bool,
    pub watch: Option<Watcher>,
    /// Conversations followed after an @: all their messages are collected.
    pub following: std::collections::HashMap<String, Watcher>,
    /// Keep following a group once it @ mentioned the user.
    pub follow_groups: bool,
    /// Seconds of silence in a conversation before the bot is told.
    pub quiet_secs: u64,
    /// The same for private chats: people wait for an answer there.
    pub quiet_direct: u64,
    /// Hours without news before a bot is reminded of an open matter.
    pub remind_hours: u64,
    pub assignments: Vec<cli_store::Assignment>,
    pub show_closed: bool,
    pub last_reminder_check: Option<std::time::Instant>,
    pub watch_kind: String,
    /// The bot told about each message (its id).
    pub watch_bot: String,
    /// Groups where the user was @ mentioned (and that were not quiet for a day): everything said there goes to the bot.
    pub engaged: std::collections::HashSet<String>,
    /// The groups and people the user ticked to watch.
    pub scope: cli_store::Scope,
    /// The dialog to choose people by organisation or role.
    pub contacts: Option<crate::contact_picker::ContactPicker>,
    pub messages: Vec<Incoming>,
    pub people: Vec<cli_store::Person>,
    pub message_count: i64,
    incoming: mpsc::Receiver<Incoming>,
    incoming_tx: mpsc::Sender<Incoming>,
    pub fresh: Vec<Incoming>,
    /// Conversations with an @ that the bot has not been told about yet: (last message, first message).
    pub waiting: std::collections::HashMap<String, (std::time::Instant, std::time::Instant, bool)>,
    refreshed: Option<std::time::Instant>,
    pub quick_output: String,
    /// Approval requests already announced.
    announced: std::collections::HashSet<u64>,
    /// New requests of agents, to be told to the user once.
    pub new_requests: Vec<String>,
    /// The new task also lets itself change things (the user ticked it).
    pub task_allow_write: bool,
    sender: mpsc::Sender<Vec<String>>,
    receiver: mpsc::Receiver<Snapshot>,
}
impl Default for Manager {
    fn default() -> Self {
        let (sender, requests) = mpsc::channel::<Vec<String>>();
        let (updates, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut output = String::new();
            loop {
                match requests.recv_timeout(Duration::from_secs(1)) {
                    Ok(args) => {
                        output = match v9_core::cli::dispatch(&args) {
                            Ok(text) if text.is_empty() => "OK".into(),
                            Ok(text) => text,
                            Err(e) => e.to_string(),
                        };
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        match v9_core::cli::dispatch(&["tick".into()]) {
                            Ok(text) if !text.is_empty() => output = text,
                            Err(e) => {
                                let text = e.to_string();
                                if !text.contains("registry busy") {
                                    output = text;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Ok(text) = v9_core::cli::dispatch(&["list".into()]) {
                    if updates
                        .send(Snapshot {
                            registry: serde_json::from_str(&text).unwrap_or_default(),
                            output: output.clone(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        let (incoming_tx, incoming) = mpsc::channel();
        let mut manager = Self {
            open: false,
            snapshot: Snapshot::default(),
            selected: String::new(),
            adding: false,
            xhs_query: String::new(),
            pick: None,
            install: None,
            install_register: None,
            marks: Default::default(),
            new_id: String::new(),
            new_exec: String::new(),
            plugin: String::new(),
            executable: String::new(),
            arguments: "[]".into(),
            task: String::new(),
            interval: 3600,
            interval_value: 1,
            interval_unit: 2,
            backlog_pending: true,
            error: String::new(),
            watch_wanted: cli_store::get_setting("dingtalk.watch").as_deref() == Some("1"),
            view: View::Plugins,
            sched_sel: String::new(),
            sched_new: false,
            watch: None,
            following: Default::default(),
            follow_groups: cli_store::get_setting("dingtalk.follow").as_deref() != Some("0"),
            quiet_direct: cli_store::get_setting("dingtalk.quiet_direct").and_then(|v| v.parse().ok()).unwrap_or(8),
            remind_hours: cli_store::get_setting("dingtalk.remind").and_then(|v| v.parse().ok()).unwrap_or(4),
            assignments: cli_store::assignments(None, false),
            show_closed: false,
            last_reminder_check: None,
            quiet_secs: cli_store::get_setting("dingtalk.quiet").and_then(|v| v.parse().ok()).unwrap_or(60),
            watch_kind: cli_store::get_setting("dingtalk.kind").unwrap_or_else(|| "all-direct,at-me".into()),
            scope: cli_store::Scope::load(),
            engaged: cli_store::follows().into_iter().map(|f| f.0).collect(),
            contacts: None,
            watch_bot: cli_store::get_setting("dingtalk.bot").unwrap_or_default(),
            messages: Vec::new(),
            people: cli_store::people(),
            message_count: 0,
            incoming,
            incoming_tx,
            fresh: Vec::new(),
            waiting: Default::default(),
            refreshed: None,
            quick_output: String::new(),
            announced: Default::default(),
            new_requests: Vec::new(),
            task_allow_write: false,
            sender,
            receiver,
        };
        manager.sched_sel = String::new();
        manager
    }
}
impl Manager {
    pub fn poll(&mut self) {
        while let Ok(snapshot) = self.receiver.try_recv() {
            self.snapshot = snapshot;
        }
        for a in self.snapshot.registry["approvals"].as_array().cloned().unwrap_or_default() {
            let id = a["id"].as_u64().unwrap_or(0);
            if a["status"] == "pending" && self.announced.insert(id) {
                let words: Vec<&str> = a["args"].as_array().map(|x| x.iter().filter_map(|w| w.as_str()).collect()).unwrap_or_default();
                self.new_requests.push(format!("{} {}", a["plugin"].as_str().unwrap_or(""), words.join(" ")));
            }
        }
        // a monitor that was on when the app closed starts again
        if self.watch.is_none() && self.watch_wanted && !self.snapshot.registry.is_null() {
            self.watch_wanted = false;
            self.start_watch();
        }
        let mut got = false;
        while let Ok(m) = self.incoming.try_recv() {
            if self.follow_groups && m.mentioned && !m.direct && !m.chat_id.is_empty() {
                // from the first @ on, the group is "engaged": all that is said there goes to the bot in batches
                cli_store::follow(&m.chat_id, &m.conversation, m.time);
                self.engaged.insert(m.chat_id.clone());
                if !self.scope.groups_only && self.watch_kind.split(',').any(|k| k == "at-me") {
                    self.follow_chat(&m.chat_id);
                }
            } else if !m.chat_id.is_empty() {
                cli_store::touch_follow(&m.chat_id, m.time);
            }
            if !m.chat_id.is_empty() {
                cli_store::touch_assignments(&m.chat_id, &m.sender, m.time);
            }
            self.fresh.push(m);
            got = true;
        }
        if let Some(c) = self.contacts.as_mut() {
            c.poll();
        }
        if self.watch.is_some() && self.scope.groups_only && self.refreshed.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            let chats: Vec<String> = self.scope.groups.iter().map(|g| g.0.clone()).collect();
            for chat in &chats {
                self.follow_chat(chat);
            }
            self.following.retain(|c, _| chats.contains(c));
            // an engaged group that was quiet for a day is let go
            let now = chrono::Local::now().timestamp_millis();
            let open = cli_store::open_chats();
            for (chat, _, last) in cli_store::follows() {
                if now - last > 24 * 3600 * 1000 && !open.contains(&chat) {
                    cli_store::unfollow(&chat);
                }
            }
        } else if self.watch.is_some() && self.follow_groups && self.refreshed.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            // conversations that went quiet for a day are let go; the others are (re)connected
            let now = chrono::Local::now().timestamp_millis();
            let open = cli_store::open_chats();
            for (chat, _, last) in cli_store::follows() {
                // a group with a matter still open is followed until the matter is closed
                if now - last > 24 * 3600 * 1000 && !open.contains(&chat) {
                    cli_store::unfollow(&chat);
                    self.following.remove(&chat);
                } else {
                    self.follow_chat(&chat);
                }
            }
            let live: Vec<String> = cli_store::follows().into_iter().map(|f| f.0).collect();
            self.following.retain(|c, _| live.contains(c));
        }
        if got || self.refreshed.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.engaged = cli_store::follows().into_iter().map(|f| f.0).collect();
            self.messages = cli_store::recent("dingtalk", 50);
            self.message_count = cli_store::count("dingtalk");
            self.assignments = cli_store::assignments(None, false);
            self.refreshed = Some(std::time::Instant::now());
        }
    }
    /// The registered executable of the DingTalk plugin, when it is enabled.
    pub fn dingtalk_executable(&self) -> Option<String> {
        let plugin = &self.snapshot.registry["plugins"]["dingtalk"];
        plugin["enabled"].as_bool().filter(|e| *e)?;
        plugin["executable"].as_str().map(str::to_owned)
    }
    /// The registered V8 ops tool (`v8ctl`), if there is one.
    pub fn v8_plugin(&self) -> Option<String> {
        self.snapshot.registry["plugins"].as_object()?.iter().find(|(id, p)| id.as_str() == "v8" || p["executable"].as_str().is_some_and(|e| e.ends_with("v8ctl"))).map(|(id, _)| id.clone())
    }
    pub fn start_watch(&mut self) {
        match self.dingtalk_executable() {
            Some(exe) => {
                let mut kinds: Vec<String> = self.watch_kind.split(',').filter(|k| !k.is_empty()).map(str::to_owned).collect();
                if self.scope.groups_only {
                    // the ticked groups have streams of their own, which carry everything said there; "@ me" stays,
                    // because only it tells the app that someone wants an answer (the other streams would be thrown away)
                    kinds.retain(|k| k != "all-group");
                }
                if kinds.is_empty() && !(self.scope.groups_only && !self.scope.groups.is_empty()) {
                    self.error = "Choose what to listen to".into();
                    return;
                }
                // the user's own name in DingTalk, to know when it is written after an @
                let exe_me = exe.clone();
                std::thread::spawn(move || {
                    let out = Command::new(exe_me).args(["contact", "user", "get-self", "-f", "json", "--yes"]).stdin(Stdio::null()).output();
                    if let Ok(out) = out {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
                            if let Some(name) = v["result"][0]["orgEmployeeModel"]["orgUserName"].as_str().filter(|n| !n.is_empty()) {
                                cli_store::set_setting("dingtalk.me_name", name);
                            }
                        }
                    }
                });
                self.watch = Some(Watcher::start_kinds(exe, &kinds, self.incoming_tx.clone()));
                cli_store::set_setting("dingtalk.watch", "1");
            }
            None => self.error = "The DingTalk plugin is not registered or disabled".into(),
        }
    }
    /// Opens the dialog to choose groups or people.
    pub fn open_contacts(&mut self, groups: bool) {
        match self.dingtalk_executable() {
            Some(exe) => self.contacts = Some(crate::contact_picker::ContactPicker::new(exe, groups, if groups { self.scope.groups.clone() } else { self.scope.people.clone() })),
            None => self.error = "The DingTalk plugin is not registered or disabled".into(),
        }
    }
    /// Saves the choice and puts it to work (the streams of the groups change).
    pub fn save_scope(&mut self) {
        self.scope.save();
        if self.watch.is_some() {
            self.stop_watch();
            self.start_watch();
        }
    }
    fn follow_chat(&mut self, chat: &str) {
        if self.following.contains_key(chat) {
            return;
        }
        if let Some(exe) = self.dingtalk_executable() {
            let target = vec!["--kind".into(), "group".into(), "--chat-id".into(), chat.to_string()];
            self.following.insert(chat.to_string(), Watcher::start(exe, target, self.incoming_tx.clone()));
        }
    }
    pub fn stop_watch(&mut self) {
        self.following.clear();
        self.watch = None;
        cli_store::set_setting("dingtalk.watch", "0");
    }
    pub fn save_watch_settings(&self) {
        cli_store::set_setting("dingtalk.kind", &self.watch_kind);
        cli_store::set_setting("dingtalk.bot", &self.watch_bot);
        cli_store::set_setting("dingtalk.follow", if self.follow_groups { "1" } else { "0" });
        cli_store::set_setting("dingtalk.quiet", &self.quiet_secs.to_string());
        cli_store::set_setting("dingtalk.quiet_direct", &self.quiet_direct.to_string());
        cli_store::set_setting("dingtalk.remind", &self.remind_hours.to_string());
    }
    /// Runs a one-off command of a plugin and keeps its output for the page.
    pub fn quick(&mut self, plugin: &str, args: &[&str]) {
        let mut command = vec!["run".to_string(), plugin.to_string()];
        command.extend(args.iter().map(|a| a.to_string()));
        self.send(command);
    }
    pub fn send(&mut self, args: Vec<String>) {
        self.error.clear();
        if self.sender.send(args).is_err() {
            self.error = "CLI worker stopped".into();
        }
    }
    pub fn run(&mut self, scheduled: bool) {
        let args: Vec<String> = match serde_json::from_str(&self.arguments) {
            Ok(args) => args,
            Err(e) => {
                self.error = e.to_string();
                return;
            }
        };
        let mut command = if scheduled {
            vec![
                "schedule".into(),
                self.task.clone(),
                self.plugin.clone(),
                self.interval.to_string(),
            ]
        } else {
            vec!["run".into(), self.plugin.clone()]
        };
        command.extend(args);
        self.send(command);
    }
}

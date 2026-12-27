//! Sending messages: the queue, edits, auto start and reconnecting.

use super::*;

impl App {
    /// Brings dropped connections back: each try waits a little longer than the one before, and
    /// the agent picks its session up again, so the conversation goes on where it was.
    pub(super) fn reconnect_tick(&mut self, ctx: &egui::Context) {
        let due: Vec<String> = self.reconnect.iter().filter(|(_, (_, at))| *at <= Instant::now()).map(|(id, _)| id.clone()).collect();
        for id in due {
            let Some(t) = self.state.thread(&id) else {
                self.reconnect.remove(&id);
                continue;
            };
            if t.live {
                self.reconnect.remove(&id);
                continue;
            }
            if t.connecting {
                continue;
            }
            let (connection, project, resume) = (t.connection.clone(), t.project.clone(), t.session.clone());
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.reconnect.remove(&id);
                continue;
            };
            let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(crate::local::chat_dir);
            if let Some(t) = self.state.thread_mut(&id) {
                t.connecting = true;
            }
            self.backend.send(Cmd::Open { thread: id, link, cwd, prompt: None, images: vec![], resume });
        }
        if let Some(next) = self.reconnect.values().map(|(_, at)| *at).min() {
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()).max(Duration::from_millis(200)));
        }
    }

    /// Sends the next queued message of every thread whose turn has ended.
    pub(super) fn send_queued(&mut self) {
        let ids: Vec<String> = self.queue.iter().filter(|(_, q)| !q.is_empty()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            let idle = self.state.thread(&id).is_some_and(|t| t.live && !t.recovering && !t.busy && !t.connecting);
            if !idle || (self.state.bot_model_for_thread(&id).is_some()
                && self.restoring.contains_key(&id)) {
                continue;
            }
            if let Some(model) = self.state.bot_model_for_thread(&id) {
                let t = self.state.thread(&id).unwrap();
                let available = t.choices.get(ChoiceKind::Model).is_some_and(|c| {
                    c.current == model || (t.remote.is_none() && c.options.iter().any(|o| o.value == model))
                });
                if !available && !self.queue[&id][0].0.trim_start().starts_with('/') {
                    let error = tr("Bot model unavailable in this conversation.");
                    if !t.alerts.iter().any(|a| a.text == error) {
                        self.state.apply(Event::ChoiceFailed { thread: id.clone(), error: error.into() });
                    }
                    continue;
                }
            }
            let Some((text, images)) = self.queue.get_mut(&id).filter(|q| !q.is_empty()).map(|q| q.remove(0)) else { continue };
            let saved = std::mem::take(&mut self.draft);
            self.draft.text = text;
            self.draft.images = images;
            self.send(&id);
            self.draft = saved;
        }
        self.queue.retain(|_, q| !q.is_empty());
    }

    /// The thread behind the start page: made when no thread is on screen (its agent then starts as for any
    /// thread on screen), made an ordinary thread once it has a message, and dropped, its agent closed, when
    /// the user goes elsewhere without having sent one.
    pub(super) fn tend_start_thread(&mut self) {
        for t in self.state.threads.iter_mut().filter(|t| t.start && (!t.items.is_empty() || self.queue.get(&t.id).is_some_and(|q| !q.is_empty()))) {
            t.start = false;
        }
        let on_screen = self.state.selected.clone();
        let left: Vec<String> = self.state.threads.iter().filter(|t| t.start && on_screen.as_deref() != Some(t.id.as_str())).map(|t| t.id.clone()).collect();
        for id in left {
            self.backend.send(Cmd::Close { thread: id.clone() });
            self.started.remove(&id);
            self.state.delete_thread(&id);
        }
        let nothing_shown = self.state.selected.as_ref().is_none_or(|s| self.state.thread(s).is_none());
        if nothing_shown && !self.state.code_mode {
            if let Some(conn) = self.connection_for_new() {
                let project = self.draft.new_project.clone().filter(|p| self.state.project(p).is_some());
                self.state.new_start_thread(&conn, project.as_deref());
                self.focus_box = true;
            }
        }
    }

    /// Starts the agent of the thread on screen as soon as it is shown, so its modes and models
    /// are there before the first message. One try per thread: a failure is shown on the thread,
    /// and the next message tries again.
    pub(super) fn autostart(&mut self) {
        let Some(id) = self.state.selected.clone() else { return };
        if self.started.contains(&id) {
            return;
        }
        let Some(t) = self.state.thread(&id) else { return };
        if t.live || t.connecting {
            return;
        }
        let (connection, project, resume) = (t.connection.clone(), t.project.clone(), t.session.clone());
        let Some(link) = self.state.connection(&connection).map(Connection::link) else { return };
        self.started.insert(id.clone());
        let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(crate::local::chat_dir);
        if let Some(t) = self.state.thread_mut(&id) {
            t.connecting = true;
        }
        self.backend.send(Cmd::Open { thread: id, link, cwd, prompt: None, images: vec![], resume });
    }

    /// Sends an edited message in place of the old one, with the pictures that were kept.
    pub(super) fn edit_send(&mut self, ctx: &egui::Context, thread: &str, index: usize, text: String, pics: Vec<String>) {
        let Some(old) = self.state.rewind_to(thread, index) else { return };
        self.backend.send(Cmd::Close { thread: thread.to_string() });
        // the files of the message stay with it
        self.draft.files = crate::runtime::attachments::files(&old);
        self.draft.snippets = Self::snippets_of_text(&old);
        self.draft.text = text;
        self.draft.images.clear();
        for data in pics {
            use base64::Engine;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) else { continue };
            let Ok(img) = attach::decode_bytes(&bytes) else { continue };
            let size = img.size;
            let thumb = Some(ctx.load_texture("edited-image", img.clone(), egui::TextureOptions::LINEAR));
            let mime_type = if bytes.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" }.to_string();
            let full = Some(Arc::new(img.clone()));
            let ready = attach::Ready { original: data.clone(), image: acp::Image { mime_type, data }, preview: img, size };
            self.draft.images.push(Pasted { pending: attach::Pending::done(ready), thumb, size, full, path: None });
        }
        self.send(thread);
    }

    pub(super) fn send(&mut self, thread: &str) {
        let text = self.draft.text.trim().to_string();
        if self.forward_to_bots(thread, &text) {
            return;
        }
        let Some(t) = self.state.thread(thread) else { return };
        if (text.is_empty() && self.draft.images.is_empty() && self.draft.files.is_empty() && self.draft.snippets.is_empty()) || t.busy {
            return;
        }
        let bot_model = self.state.bot_model_for_thread(thread).map(str::to_owned).filter(|_| !text.starts_with('/'));
        let model_change = if let Some(value) = &bot_model {
            match t.choices.get(ChoiceKind::Model) {
                Some(c) if c.current == *value => None,
                Some(c) if t.remote.is_none() && c.options.iter().any(|o| o.value == *value) => {
                    Some((c.via.clone(), value.clone(), c.current.clone()))
                }
                _ if (t.live && !self.restoring.contains_key(thread)) || t.remote.is_some() => {
                    self.state.apply(Event::ChoiceFailed { thread: thread.into(), error: tr("Bot model unavailable in this conversation.").into() });
                    return;
                }
                _ => None,
            }
        } else { None };
        if t.remote.is_some() && !(self.draft.images.is_empty() && self.draft.files.is_empty()) {
            use crate::remote::attachments::{Attachment, Batch};
            let result = (|| -> Result<(), String> {
                let mut batch = Batch::default();
                for img in &self.draft.images { batch.add(Attachment::image(img.pending.wait()?.data))?; }
                let mut parts = self.draft.snippets.iter().map(|s| self.snippet_of(s).mark()).collect::<Vec<_>>();
                parts.push(text);
                self.remote.send_files(thread, parts.join("\n"), &self.draft.files, batch.finish())
            })();
            match result {
                Ok(()) => {
                    self.draft.text.clear();
                    self.draft.images.clear();
                    self.draft.files.clear();
                    self.draft.snippets.clear();
                }
                Err(e) => self.paste_error = Some(e),
            }
            return;
        }
        if t.busy { return; }
        // client-side slash commands, for agents that do not have them
        if t.live && text == "/compact" && !t.commands.iter().any(|(n, _)| n == "compact") {
            self.draft.text.clear();
            self.compact(thread.to_string());
            return;
        }
        let no_text = text.is_empty();
        let (live, connecting, connection, project, resume) = (t.live, t.connecting, t.connection.clone(), t.project.clone(), t.session.clone());
        // the files in the box lead the message: Word, Excel and text files as lines the conversation shows as
        // cards and the connection turns into uploads; the others by path
        let text = if self.draft.files.is_empty() {
            text
        } else {
            let files = std::mem::take(&mut self.draft.files);
            let (mut lead, mut paths) = (String::new(), Vec::new());
            for f in &files {
                if crate::doctext::kind(f).is_some() {
                    lead.push_str(&crate::runtime::attachments::mark(f));
                    lead.push('\n');
                } else {
                    paths.push(f.display().to_string());
                }
            }
            if !paths.is_empty() {
                lead.push_str(&paths.join(" "));
                lead.push('\n');
            }
            format!("{lead}{text}").trim_end().to_string()
        };
        // the pieces of code from the editor: what they are, then what is asked about them
        let text = if self.draft.snippets.is_empty() {
            text
        } else {
            let pieces = std::mem::take(&mut self.draft.snippets);
            let blocks: Vec<String> = pieces.iter().map(|s| self.snippet_of(s).mark()).collect();
            format!("{}\n{text}", blocks.join("\n")).trim_end().to_string()
        };
        // still (re)connecting: hold the message until the agent is there
        let wait_for_model = bot_model.is_some() && (!live || self.restoring.contains_key(thread));
        if wait_for_model && !live && !connecting {
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.state.apply(Event::OpenFailed { thread: thread.into(), error: "This thread's connection was removed.".into() });
                return;
            };
            let cwd = project.as_ref().and_then(|p| self.state.project(p).map(|p| p.path.clone())).unwrap_or_else(crate::local::chat_dir);
            self.state.thread_mut(thread).unwrap().connecting = true;
            self.backend.send(Cmd::Open { thread: thread.into(), link, cwd, prompt: None, images: vec![], resume });
            let images = std::mem::take(&mut self.draft.images);
            self.draft.text.clear();
            self.queue.entry(thread.to_string()).or_default().push((text, images));
            return;
        }
        if (connecting && !live) || wait_for_model {
            let images = std::mem::take(&mut self.draft.images);
            self.draft.text.clear();
            self.queue.entry(thread.to_string()).or_default().push((text, images));
            return;
        }
        // pictures the agent would refuse stay behind
        if t.takes_images == Some(false) {
            self.draft.images.clear();
            if no_text {
                return;
            }
        }
        self.draft.text.clear();
        // a forked or rewound thread's new session starts from the earlier conversation
        let shown_text = text.clone();
        // the skills the message names with an @: the agent is told to load them first
        self.refresh_mention(thread);
        let skills = crate::skills::mentioned(&text, &self.skills.mention);
        let text = if skills.is_empty() { text } else { format!("{}\n{text}", crate::skills::use_prompt(&skills)) };
        let selected = super::composer::plugin_tools().map(|(name, ..)| name)
            .filter(|name| text.split_whitespace().any(|word| word.strip_prefix('@') == Some(*name)))
            .collect::<Vec<_>>();
        let text = if selected.is_empty() { text } else {
            format!("Use the selected v9-workspace tools for this request: {}.\n{text}", selected.join(", "))
        };
        let text = match self.state.thread_bot(thread) { Some(bot) => bot.prompt(text), None => text };
        let text = match self.state.thread_mut(thread).and_then(|t| t.carry.take()) {
            Some(history) => format!("Earlier conversation, for context only:\n\n{history}\n\nNew message:\n{text}"),
            None => text,
        };
        let (images, originals): (Vec<acp::Image>, Vec<String>) = std::mem::take(&mut self.draft.images).into_iter().filter_map(|p| Some((p.pending.wait().ok()?, p.pending.wait_original()?))).unzip();
        self.state.push_pics(thread, originals);
        // the thread shows "[Image #1]" where an image went, as Claude Code does
        let marks: Vec<String> = (1..=images.len()).map(|n| format!("[Image #{n}]")).collect();
        let shown = [marks.join(" "), shown_text].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        let shown = match &self.speaking_bot { Some(bot) => crate::runtime::attachments::bot_mark(bot) + &shown, None => shown };
        self.clear_completion_notice(thread);
        self.interrupted.remove(thread);
        self.questions.remove(thread);
        self.state.push_user(thread, &shown);
        if live {
            let cmd = match model_change {
                Some((via, model, previous)) => Cmd::BotPrompt { thread: thread.into(), text, images, via, model, previous },
                None => Cmd::Prompt { thread: thread.into(), text, images },
            };
            self.backend.send(cmd);
        } else if !connecting {
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.state.apply(Event::OpenFailed { thread: thread.into(), error: "This thread's connection was removed.".into() });
                return;
            };
            let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(crate::local::chat_dir);
            if let Some(t) = self.state.thread_mut(thread) {
                t.connecting = true;
            }
            self.backend.send(Cmd::Open { thread: thread.into(), link, cwd, prompt: Some(text), images, resume });
        }
    }
}

/// How many times a dropped connection is retried before the thread waits for the next message.
pub(super) const RECONNECT_TRIES: u32 = 6;

/// 1s, 2s, 4s, 8s, 16s, then 30s.
pub(super) fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.saturating_sub(1).min(5)).min(30))
}

/// The bots a message names with an @ (their name without spaces), once each.
pub(super) fn mentioned_bots(text: &str, bots: &[crate::model::Bot], own: Option<&str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let Some(name) = word.strip_prefix('@') else { continue };
        let name = name.trim_end_matches(|c: char| !c.is_alphanumeric());
        if let Some(b) = bots.iter().find(|b| Some(b.id.as_str()) != own && !b.mention().is_empty() && b.mention().eq_ignore_ascii_case(name)) {
            if !found.contains(&b.id) {
                found.push(b.id.clone());
            }
        }
    }
    found
}

impl App {
    /// A message that names bots with an @ goes to them instead of to this conversation's agent: each gets
    /// the latest of the conversation as context, answers in its own conversation, and the reply shows up
    /// there as unread. Returns whether the message was taken.
    fn forward_to_bots(&mut self, thread: &str, text: &str) -> bool {
        let Some(t) = self.state.thread(thread) else { return false };
        if t.busy || t.remote.is_some() || text.starts_with('/') {
            return false;
        }
        let own = t.bot_id.clone();
        let ids = mentioned_bots(text, &self.state.bot.profiles, own.as_deref());
        if ids.is_empty() {
            return false;
        }
        const KEEP: usize = 12;
        const CAP: usize = 1500;
        let cut = |x: &str| -> String { if x.chars().count() > CAP { x.chars().take(CAP).collect::<String>() + "…" } else { x.to_string() } };
        let mut rows: Vec<String> = t.items.iter().filter_map(|i| match i {
            Item::User(x) => Some(match crate::runtime::attachments::bot_of(x) { Some((bot, said)) => format!("{bot} (a bot): {}", cut(said)), None => format!("User: {}", cut(x)) }),
            Item::Agent(x) => Some(format!("Assistant: {}", cut(x))),
            _ => None,
        }).collect();
        rows.drain(..rows.len().saturating_sub(KEEP));
        let (project, connection) = (t.project.clone(), t.connection.clone());
        let where_ = project.as_deref().and_then(|p| self.state.project(p)).map(|p| format!(" in the project \"{}\" ({})", p.name, p.path)).unwrap_or_default();
        // inside the forwarded text the names are plain words, so that it is not forwarded again
        let plain = text.split_whitespace().map(|w| {
            let bare = w.strip_prefix('@').unwrap_or(w);
            if w.starts_with('@') && self.state.bot.profiles.iter().any(|b| bare.trim_end_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case(&b.mention())) { bare } else { w }
        }).collect::<Vec<_>>().join(" ");
        let context = if rows.is_empty() { String::new() } else { format!("\n\nThe conversation so far:\n{}", rows.join("\n\n")) };
        let project_id = project.as_deref().map(|p| format!(" Its project id is {p}.")).unwrap_or_default();
        let message = format!("The user mentioned you with an @ in another conversation (id {thread}){where_}.{project_id}{context}\n\nTheir message to you:\n{plain}\n\n\
            Work out what they want and do it. You can operate this app through your `app` tool (call op \"list\" to see what it offers): \
            read_thread for more of that conversation, list_projects and list_threads, send_message to talk in a project's conversations, \
            read_quota (the account quota), team_overview, read_issue and comment_issue for team issues, dm_contacts, dm_read and dm_send for private messages, and more. \
            When the task is about a project (its code, git, files, builds), do not do it in your own shell: find the project with list_projects, \
            then see its conversations with list_threads {{project: its name}} and choose the one whose topic fits the task best (not just the newest or the first; read read_thread if the titles do not tell), and give the work to it with send_message {{id, text: the prompt, with everything it needs}}. If none fits, open a new one with send_message {{project, new: true, text}}. \
            Your last message of the task, when you have finished it, is put into the conversation they wrote in automatically, under your name: write it for them, and do not repeat it with post_reply (use post_reply only for an update on the way). Every message you write into another conversation is followed: when its turn ends, what came of it (its answer, or what went wrong) is handed back to you here, and you decide the next step: write again with send_message {{id, text}}, or, when the task is done, give the result in your last message. If you cannot decide (it needs their permission or choice, something is missing, or it keeps failing), do not guess: call the app op ask_user {{text}} and the user takes over. Meanwhile poll read_thread on the id it returns until busy is false, and take the answer from there. Use your other tools (files, terminal, browser) for what is not about a project. When you have the result, say it in your last message.");
        // the user's own words stay in this conversation; the attachments in the box stay in the box
        // (not push_user: that starts a turn, and no agent of this conversation will answer)
        if let Some(t) = self.state.thread_mut(thread) {
            t.record_message_time();
            t.items.push(Item::User(text.to_string()));
        }
        self.draft.text.clear();
        let stash = (std::mem::take(&mut self.draft.images), std::mem::take(&mut self.draft.files), std::mem::take(&mut self.draft.snippets));
        let keep = self.state.selected.clone();
        for id in ids {
            let Some(bot) = self.state.bot.profiles.iter().find(|b| b.id == id).cloned() else { continue };
            self.greet.retain(|(b, _)| *b != id);
            self.greet.push((id.clone(), std::time::Instant::now()));
            let target = bot.last_thread.clone().filter(|l| self.state.thread(l).is_some_and(|t| t.bot_id.as_deref() == Some(id.as_str()) && t.remote.is_none() && !t.start));
            let target = match target {
                Some(l) => l,
                None => {
                    let connection = bot.connection.clone().filter(|c| self.state.connection(c).is_some()).unwrap_or_else(|| connection.clone());
                    let new = self.state.new_thread(&connection, project.as_deref());
                    if let Some(t) = self.state.thread_mut(&new) {
                        t.bot_id = Some(id.clone());
                    }
                    if let Some(b) = self.state.bot.profiles.iter_mut().find(|b| b.id == id) {
                        b.last_thread = Some(new.clone());
                    }
                    new
                }
            };
            // a bot works for one conversation at a time: another that names it meanwhile waits its turn, and keeps
            // where it came from, so that each answer goes back to the conversation that asked
            let waits = self.mission_active(&target);
            let note = if waits { tr("{} is busy with another task: yours is next.") } else { tr("Passed to {} with the conversation so far. Its answer will appear here.") };
            if waits {
                self.missions.entry(target.clone()).or_default().push_back((message.clone(), thread.to_string()));
            } else {
                self.start_mission(&target, thread, message.clone());
            }
            if let Some(t) = self.state.thread_mut(thread) {
                t.items.push(Item::Notice(format!("ℹ {}", note.replace("{}", bot.name.trim()))));
            }
        }
        self.state.selected = keep;
        (self.draft.images, self.draft.files, self.draft.snippets) = stash;
        self.dirty = true;
        self.save_soon(true);
        true
    }
}

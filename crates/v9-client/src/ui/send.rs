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
            if !idle {
                continue;
            }
            let Some((text, images)) = self.queue.get_mut(&id).filter(|q| !q.is_empty()).map(|q| q.remove(0)) else { continue };
            let files = std::mem::take(&mut self.draft.files);
            let saved = std::mem::replace(&mut self.draft.text, text);
            let saved_images = std::mem::replace(&mut self.draft.images, images);
            self.send(&id);
            self.draft.files = files;
            self.draft.text = saved;
            self.draft.images = saved_images;
        }
        self.queue.retain(|_, q| !q.is_empty());
    }

    /// The thread behind the start page: made when no thread is on screen (its agent then starts as for any
    /// thread on screen), made an ordinary thread once it has a message, and dropped, its agent closed, when
    /// the user goes elsewhere without having sent one.
    pub(super) fn tend_start_thread(&mut self) {
        for t in self.state.threads.iter_mut().filter(|t| t.start && !t.items.is_empty()) {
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
        if t.live || t.connecting || t.busy {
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
        let Some(t) = self.state.thread(thread) else { return };
        if (text.is_empty() && self.draft.images.is_empty() && self.draft.files.is_empty() && self.draft.snippets.is_empty()) || t.busy {
            return;
        }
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
        if connecting && !live {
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
        let text = match self.state.thread_mut(thread).and_then(|t| t.carry.take()) {
            Some(history) => format!("Earlier conversation, for context only:\n\n{history}\n\nNew message:\n{text}"),
            None => text,
        };
        let (images, originals): (Vec<acp::Image>, Vec<String>) = std::mem::take(&mut self.draft.images).into_iter().filter_map(|p| Some((p.pending.wait().ok()?, p.pending.wait_original()?))).unzip();
        self.state.push_pics(thread, originals);
        // the thread shows "[Image #1]" where an image went, as Claude Code does
        let marks: Vec<String> = (1..=images.len()).map(|n| format!("[Image #{n}]")).collect();
        let shown = [marks.join(" "), shown_text].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        self.clear_completion_notice(thread);
        self.interrupted.remove(thread);
        self.questions.remove(thread);
        self.state.push_user(thread, &shown);
        if live {
            self.backend.send(Cmd::Prompt { thread: thread.into(), text, images });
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

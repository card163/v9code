//! Results from the background (`drain`), turn notifications and saving.

use super::*;

impl App {
    /// Tells the backend which terminal the user is looking at, so an agent reading "the terminal"
    /// reads that one.
    fn sync_panel_front(&self) {
        let Some(id) = self.state.selected.as_deref() else { return };
        let front = self.state.thread(id).filter(|_| self.pane_open && self.terminal_open && self.active == Pane::Terminal).and_then(|t| {
            t.active_term.clone().filter(|a| t.terminals.iter().any(|x| x.id == *a)).or_else(|| t.terminals.last().map(|x| x.id.clone()))
        });
        crate::local::set_panel_front(id, front);
    }

    pub(super) fn drain(&mut self, ctx: &egui::Context, background: bool) {
        if !background {
            // A quick return before the suggestion arrived must not lose the reminder.
            self.completed_threads.extend(self.pending_notices.drain().map(|(_, (id, _))| id));
        }
        self.sync_panel_front();
        for (thread, path) in std::mem::take(&mut *FETCH_QUEUE.lock().unwrap()) {
            self.backend.send(Cmd::Fetch { thread, path });
        }
        self.backend.set_focus(self.state.selected.as_deref());
        while let Ok(out) = self.backend.out.try_recv() {
            if !matches!(out, Out::AgentUsage { .. } | Out::UsageRedeemed { .. }) {
                self.dirty = true;
                // only what happens in the thread on screen moves its scroll position
                self.scroll_down |= match &out {
                    Out::Recovering { .. } => false,
                    Out::Event(e) => self.state.selected.as_deref() == Some(e.thread()),
                    _ => true,
                };
            }
            match out {
                Out::AgentUsage { thread, link, started, snapshot } => {
                    if let Some(connection) = self.state.thread(&thread).filter(|t| t.live)
                        .and_then(|t| self.state.connection(&t.connection)).filter(|c| c.link() == link)
                    {
                        let usage = self.agent_usage.entry(connection.id.clone()).or_default();
                        usage.use_link(&link);
                        usage.arrived(thread, started, snapshot);
                    }
                }
                Out::UsageRedeemed { key, result } => {
                    if let Some(usage) = self.agent_usage.values_mut().find(|usage| usage.waiting_for(&key)) {
                        usage.redeemed(result);
                    }
                }
                Out::Recovering { thread, active } => {
                    if let Some(t) = self.state.thread_mut(&thread) {
                        t.recovering = active;
                    }
                }
                Out::Question { thread, question, options, reply } => {
                    if self.state.thread(&thread).is_some_and(|t| t.busy) {
                        if self.unwatched(&thread, background) {
                            self.push_notice(Some(&thread), None, tr("A question needs your reply.").to_string());
                        }
                        self.questions.remove(&thread);
                        self.live_questions.entry(thread).or_default().push_back(LiveQuestion { selected: None, draft: String::new(), notified: false, title: question, options, reply });
                    }
                }
                Out::Event(e) => {
                    // a turn cut off by a lost connection is resumed when the agent is back
                    match &e {
                        Event::Closed { thread } | Event::Done { thread, result: Err(_) }
                            if self.state.thread(thread).is_some_and(|t| t.busy) =>
                        {
                            self.interrupted.insert(thread.clone(), Instant::now());
                        }
                        Event::Done { thread, result: Ok(_) } => {
                            self.interrupted.remove(thread);
                        }
                        _ => {}
                    }
                    let resume_turn = match &e {
                        Event::Opened { thread, .. } => self.interrupted.remove(thread).filter(|at| at.elapsed() < Duration::from_secs(600)).map(|_| thread.clone()),
                        _ => None,
                    };
                    if let Event::Done { thread, .. } | Event::Closed { thread } = &e {
                        self.live_questions.remove(thread);
                        self.permission_notices.remove(thread);
                    }
                    if let Event::Permission { thread, req, .. } = &e {
                        if self.unwatched(thread, background) {
                            self.push_notice(Some(thread), None, tr("A permission request needs your approval.").to_string());
                        }
                        self.permission_notices.entry(thread.clone()).or_default().push(req.clone());
                    }
                    let refresh = match &e {
                        Event::Done { thread, .. } | Event::CheckpointCreated { thread, .. } | Event::Restored { thread, .. } => {
                            self.state.selected.as_deref() == Some(thread.as_str())
                        }
                        _ => false,
                    };
                    self.want_diff |= refresh && self.changes_open;
                    match &e {
                        Event::Fetched { thread, path, result } => fetch_done(thread, path, result),
                        Event::AgentUi { thread, id, op, args } => {
                            let result = self.run_agent_op(thread, op, args);
                            crate::appctl::reply(*id, result);
                        }
                        // an agent uses the terminal: open the panel so the user sees it
                        Event::TermReveal { thread } if self.state.selected.as_deref() == Some(thread.as_str()) => {
                            self.show_tab(Pane::Terminal);
                        }
                        // a live connection that ends by itself is brought back
                        Event::Closed { thread } if self.state.thread(thread).is_some_and(|t| t.live || t.connecting) => {
                            self.reconnect.insert(thread.clone(), (1, Instant::now() + backoff(1)));
                        }
                        Event::OpenFailed { thread, .. } => {
                            if let Some(&(n, _)) = self.reconnect.get(thread) {
                                if n >= RECONNECT_TRIES {
                                    // say so, but keep trying slowly: a proxy that restarts or a laptop
                                    // that wakes without network comes back after more than a minute
                                    self.gave_up.insert(thread.clone(), Instant::now());
                                    self.reconnect.insert(thread.clone(), (n, Instant::now() + backoff(n + 1)));
                                } else {
                                    self.reconnect.insert(thread.clone(), (n + 1, Instant::now() + backoff(n + 1)));
                                }
                            } else if self.state.selected.as_deref() == Some(thread.as_str()) && self.state.thread(thread).is_some_and(|t| !t.live) {
                                // the first start of the thread on screen failed (no network yet, a proxy that is down):
                                // keep trying, as for a connection that dropped, instead of waiting for the next message
                                self.reconnect.insert(thread.clone(), (1, Instant::now() + backoff(1)));
                            }
                        }
                        Event::Opened { thread, .. } => {
                            self.reconnect.remove(thread);
                            self.gave_up.remove(thread);
                        }
                        _ => {}
                    }
                    let ended = match &e {
                        Event::Done { thread, result: Ok(reason) } => Some((thread.clone(), if reason == "cancelled" { bot_report::End::Stopped } else { bot_report::End::Finished })),
                        Event::Done { thread, result: Err(_) } | Event::Closed { thread } => Some((thread.clone(), bot_report::End::Failed)),
                        _ => None,
                    };
                    let finished = match &e {
                        Event::Done { thread, result: Ok(reason) } if reason != "cancelled" => Some(thread.clone()),
                        _ => None,
                    };
                    if let Event::Completion { id, text, .. } = &e {
                        self.code.completion_arrived(*id, text.clone());
                    }
                    let incoming = match &e {
                        Event::Update { thread, update: acp::Update::AgentText(_) } => Some(thread.clone()),
                        Event::Closed { thread } | Event::Done { thread, result: Err(_) } => {
                            self.questions.remove(thread);
                            None
                        }
                        Event::Done { thread, result: Ok(reason) } if reason == "cancelled" => {
                            self.questions.remove(thread);
                            None
                        }
                        _ => None,
                    };
                    let suggestion = match &e {
                        Event::Assist { notice: Some(key), next, .. } => self.pending_notices.remove(key)
                            .map(|(id, _)| (id, next.clone())),
                        _ => None,
                    };
                    // the end of a turn that was asked for a summary: Some(true) it answered, Some(false) it did not
                    let summarized = match &e {
                        Event::Done { thread, result } if self.compacting.contains(thread) => Some((thread.clone(), matches!(result, Ok(r) if r != "cancelled"))),
                        Event::Closed { thread } if self.compacting.contains(thread) => Some((thread.clone(), false)),
                        _ => None,
                    };
                    // an opened session offers its choices next: they are put back to the user's picks
                    match &e {
                        Event::Opened { thread, .. } => {
                            self.restoring.insert(thread.clone(), None);
                        }
                        Event::Closed { thread } | Event::OpenFailed { thread, .. } => {
                            self.restoring.remove(thread);
                        }
                        _ => {}
                    }
                    let choices_of = match &e {
                        Event::Choices { thread, .. } | Event::ChoiceSet { thread, .. } | Event::ChoiceFailed { thread, .. } => Some(thread.clone()),
                        _ => None,
                    };
                    let asked = if let Event::Permission { thread, .. } = &e { Some(thread.clone()) } else { None };
                    let opened = if let Event::Opened { thread, .. } = &e { Some(thread.clone()) } else { None };
                    self.state.apply(e);
                    // the first message went out while the agent was still connecting: its title is asked for now
                    if let Some(id) = opened.filter(|id| self.state.thread(id).is_some_and(|t| t.title_pending)) {
                        self.ask_title(&id);
                    }
                    if let Some(id) = asked {
                        self.answer_waiting(&id);
                    }
                    if let Some(id) = choices_of {
                        self.restore_choices(&id);
                    }
                    if let Some((id, answered)) = summarized {
                        self.compacting.remove(&id);
                        let summary = self.state.thread(&id).and_then(|t| t.items.iter().rev().find_map(|i| if let Item::Agent(s) = i { Some(s.clone()) } else { None }));
                        if let (true, Some(summary)) = (answered, summary) {
                            if self.state.compact_to(&id, &summary) {
                                self.backend.send(Cmd::Close { thread: id });
                            }
                        }
                    }
                    if let Some(id) = resume_turn {
                        // tell the agent on the proxy side to go on with what it was doing
                        let text = "The connection was interrupted and has been restored. Please continue the task you were working on from where it stopped; do not repeat work that is already done.";
                        // not shown as a message: the turn simply goes on after what was already shown
                        self.state.resume_turn(&id);
                        self.backend.send(Cmd::Prompt { thread: id, text: text.into(), images: vec![] });
                    }
                    if let Some((id, next)) = suggestion {
                        self.notify_turn_finished(ctx, &id, next.as_deref());
                    }
                    if let Some(id) = incoming {
                        if let Some(Item::Agent(text)) = self.state.thread(&id).and_then(|t| t.items.last()) {
                            if text.len() <= 7000 && choice_prompt(text).is_some() {
                                let notified = self.questions.get(&id).is_some_and(|q| q.notified && text.starts_with(&q.text));
                                let (draft, selected) = self.questions.remove(&id).filter(|q| text.starts_with(&q.text))
                                    .map(|q| (q.draft, q.selected)).unwrap_or_default();
                                self.questions.insert(id, StreamedQuestion { selected, draft, text: text.clone(), updated: Instant::now(), notified });
                            } else if self.questions.get(&id).is_some_and(|q| text.starts_with(&q.text)) {
                                self.questions.remove(&id);
                            }
                        }
                    }
                    if let Some(id) = finished {
                        if self.unwatched(&id, background) {
                            self.push_notice(Some(&id), None, tr("Response ready").to_string());
                        }
                        let needs_notice = !self.questions.contains_key(&id);
                        // a bot answered in a conversation that is not the one in view: the system is told at once
                        let bot_unseen = needs_notice && !background && self.unwatched(&id, false) && self.state.thread(&id).is_some_and(|t| t.bot_id.is_some());
                        if bot_unseen {
                            self.desktop_notice(ctx, &id, tr("Response ready. Click to view.").to_owned());
                        } else if needs_notice && !background {
                            self.completed_threads.insert(id.clone());
                        }
                        let notice = (background && needs_notice).then(new_id);
                        if let Some(key) = &notice {
                            self.pending_notices.insert(key.clone(), (id.clone(), Instant::now() + Duration::from_secs(8)));
                        }
                        self.assist(&id, notice);
                    }
                    // a turn of a conversation a bot wrote into has ended (well or not): the bot is told
                    if let Some((id, end)) = ended {
                        self.report_to_bot(&id);
                        self.finish_bot_turn(&id, end);
                        self.watch_by_residents(&id, end);
                    }
                }
                Out::Stats { host, result } => {
                    if let Some(stats) = self.server_stats.get_mut(&host) {
                        stats.pending = false;
                        stats.result = Some(result);
                    }
                }
                Out::Agents { key, result } => {
                    if self.sniffed.as_ref().is_some_and(|(k, _)| *k == key) {
                        self.sniffed = Some((key, match result {
                            Ok((names, default)) => Sniff::Found(names, default),
                            Err(e) => Sniff::Failed(e),
                        }));
                    }
                }
                Out::Probe { connection, result } => {
                    self.probes.insert(connection, result.map(|r| format!("Connected: {r}")).unwrap_or_else(|e| format!("Failed: {e}")));
                }
            }
        }
        let now = Instant::now();
        if background {
            for id in self.take_completed_threads() {
                let next = self.state.thread(&id).and_then(|t| t.suggestion.as_deref());
                self.notify_turn_finished(ctx, &id, next);
            }
            for (id, message) in self.take_interaction_notices(ctx, now) {
                self.desktop_notice(ctx, &id, message.to_owned());
            }
        }
        let mut expired = Vec::new();
        self.pending_notices.retain(|_, (id, deadline)| {
            if *deadline <= now {
                expired.push(id.clone());
                return false;
            }
            ctx.request_repaint_after(*deadline - now);
            true
        });
        for id in expired {
            self.notify_turn_finished(ctx, &id, None);
        }
    }

    pub(super) fn take_completed_threads(&mut self) -> Vec<String> {
        self.completed_threads.drain().filter(|id| {
            self.state.thread(id).is_some_and(|t| !t.busy)
                && !self.questions.contains_key(id)
                && !self.queue.get(id).is_some_and(|q| !q.is_empty())
        }).collect()
    }

    pub(super) fn clear_completion_notice(&mut self, id: &str) {
        self.completed_threads.remove(id);
        self.pending_notices.retain(|_, (thread, _)| thread != id);
    }

    // Check on focus loss too, including questions that arrived while the user was reading.
    pub(super) fn take_interaction_notices(&mut self, ctx: &egui::Context, now: Instant) -> Vec<(String, &'static str)> {
        let mut notices = Vec::new();
        for (id, requests) in self.permission_notices.drain() {
            if !requests.is_empty() {
                notices.push((id, tr("A permission request needs your approval.")));
            }
        }
        for (id, queue) in &mut self.live_questions {
            if let Some(q) = queue.front_mut().filter(|q| !q.notified) {
                q.notified = true;
                notices.push((id.clone(), tr("A question needs your reply.")));
            }
        }
        for (id, q) in &mut self.questions {
            if q.notified || self.live_questions.get(id).is_some_and(|queue| !queue.is_empty()) {
                continue;
            }
            let Some(thread) = self.state.thread(id) else { continue };
            let remaining = CHOICE_DELAY.saturating_sub(now.saturating_duration_since(q.updated));
            if thread.busy && !remaining.is_zero() {
                ctx.request_repaint_after(remaining);
                continue;
            }
            q.notified = true;
            notices.push((id.clone(), tr("A question needs your reply.")));
        }
        notices
    }

    pub(super) fn open_notice(&mut self, ctx: &egui::Context, id: String) {
        // a notice about a person (a team message) opens their conversation
        if let Some(user) = id.strip_prefix("peer:").and_then(|u| u.parse::<u64>().ok()) {
            self.show_peer(ctx, user);
            return;
        }
        let Some(thread) = self.state.thread(&id) else { return };
        if let Some(project) = thread.project.clone().filter(|p| self.state.project(p).is_some()) {
            self.code.project = Some(project);
        }
        self.code.file_front = false;
        self.state.code_mode = false;
        self.settings_open = false;
        self.pane_max = false;
        self.apply(Action::Select(id));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn notify_turn_finished(&self, ctx: &egui::Context, id: &str, next: Option<&str>) {
        let body = match next.map(str::trim).filter(|s| !s.is_empty()) {
            Some(text) => trf("Response ready. Next step: {}", &[&text.chars().take(120).collect::<String>()]),
            None => tr("Response ready. Click to view.").to_owned(),
        };
        self.desktop_notice(ctx, id, body);
    }

    fn desktop_notice(&self, ctx: &egui::Context, id: &str, body: String) {
        let Some(thread) = self.state.thread(id) else { return };
        let title: String = thread.title.lines().next().unwrap_or_default().chars().take(80).collect();
        let summary = if title.is_empty() { "V9 Code".to_owned() } else { title };
        // a bot's conversation has its own sound; other threads stay quiet as before
        let sound = if thread.bot_id.is_some() { self.sound_for(alerts::Kind::Bot) } else { None };
        let face = self.state.thread_bot(id).map(|b| alerts::Face::Bot(b.avatar));
        self.desktop_alert(ctx, id.to_owned(), summary, body, sound, face, false);
    }

    /// A notification of the system; a click on it sends `id` to the window (a thread, or a person).
    pub(super) fn desktop_alert(&self, ctx: &egui::Context, id: String, summary: String, body: String, sound: Option<&'static str>, face: Option<alerts::Face>, reply: bool) {
        let (ctx, clicks, replies) = (ctx.clone(), self.notice_clicks.0.clone(), self.notice_replies.0.clone());
        let _ = (&replies, reply);
        // Desktop notification services can block while connecting.
        std::thread::spawn(move || {
            // the face of the person or bot it is from (made here: a person's picture may have to be fetched).
            // macOS shows it at the right of the notification; the icon at the left is always the app's own
            let file = face.as_ref().and_then(alerts::face_file).map(|f| f.to_string_lossy().into_owned());
            let mut notification = notify_rust::Notification::new();
            notification.summary(&summary).body(&body);
            if let Some(sound) = sound {
                notification.sound_name(sound);
            }
            if let Some(file) = &file {
                notification.image_path(file);
                #[cfg(all(unix, not(target_os = "macos")))]
                notification.icon(file);
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            notification.action("default", "Open");
            #[cfg(windows)]
            {
                alerts::register_app_id();
                notification.app_id(alerts::APP_ID);
            }
            // macOS: a field to type the answer in, under the notification (what the person said to this one)
            #[cfg(target_os = "macos")]
            if reply {
                notification.reply("回复…");
            }
            // macOS asks, from this thread, whether the main thread is idling in its run loop at that very moment; while
            // the window is drawing it is not, and the notice is refused. The next moment it is: try again a few times
            let mut tries = 0;
            let shown = loop {
                match notification.show() {
                    Err(err) if tries < 40 && err.to_string().contains("Mainthread not running") => {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                    other => break other,
                }
            };
            match shown {
                // Windows tells a click on the toast from its being closed by the kind of response
                #[cfg(windows)]
                Ok(handle) => {
                    let _ = handle.wait_for_response(move |response: &notify_rust::NotificationResponse| {
                        if matches!(response, notify_rust::NotificationResponse::Default) && clicks.send(id).is_ok() {
                            ctx.request_repaint();
                        }
                    });
                }
                #[cfg(target_os = "macos")]
                Ok(handle) => {
                    let _ = handle.wait_for_response(move |response: &notify_rust::NotificationResponse| match response {
                        notify_rust::NotificationResponse::Reply(text) if !text.trim().is_empty() => {
                            if replies.send((id.clone(), text.clone())).is_ok() {
                                ctx.request_repaint();
                            }
                        }
                        notify_rust::NotificationResponse::Default => {
                            if clicks.send(id.clone()).is_ok() {
                                ctx.request_repaint();
                            }
                        }
                        _ => {}
                    });
                }
                #[cfg(all(not(windows), not(target_os = "macos")))]
                Ok(handle) => handle.wait_for_action(move |action| {
                    if action == "default" && clicks.send(id).is_ok() {
                        ctx.request_repaint();
                    }
                }),
                Err(err) => alerts::log_failure(&format!("Desktop notification failed: {err}")),
            }
        });
    }

    /// Asks for the title of a thread from its first message, as soon as that is sent (no need to wait for the answer).
    pub(super) fn ask_title(&mut self, id: &str) {
        let Some(t) = self.state.thread_mut(id) else { return };
        t.title_pending = false;
        let user = t.items.iter().find_map(|i| if let Item::User(u) = i { Some(crate::runtime::attachments::display(u)) } else { None }).unwrap_or_default();
        if !user.trim().is_empty() {
            self.backend.send(Cmd::Assist { thread: id.to_string(), user, agent: String::new(), want_title: true, notice: None });
        }
    }

    /// After a turn: asks the agent for the next-message suggestion. The title was asked for when the first
    /// message went out; a thread that still has none (a bot wrote into it) gets it here. Made once, never again.
    /// Hidden threads defer suggestions unless a background notification needs one.
    pub(super) fn assist(&mut self, id: &str, notice: Option<String>) {
        let Some(t) = self.state.thread(id).filter(|t| t.live) else { return };
        let users = t.items.iter().filter(|i| matches!(i, Item::User(_))).count();
        let user = t.items.iter().rev().find_map(|i| if let Item::User(u) = i { Some(crate::runtime::attachments::display(u)) } else { None }).unwrap_or_default();
        let from = t.items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
        let agent = t.items[from..].iter().filter_map(|i| if let Item::Agent(a) = i { Some(a.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
        if user.is_empty() || agent.is_empty() {
            return;
        }
        let on_screen = notice.is_some() || self.state.selected.as_deref() == Some(id);
        // the first turn names a thread; one that still has no name after more (a bot wrote into it) is named now
        let want_title = (users == 1 || t.title == "New thread" || t.title.is_empty()) && !t.title_given && !t.title_asked;
        if let Some(t) = self.state.thread_mut(id) {
            t.assist_owed = !assist_now(on_screen, want_title);
        }
        if assist_now(on_screen, want_title) {
            self.backend.send(Cmd::Assist { thread: id.to_string(), user, agent, want_title, notice });
        }
    }

    /// Asks for the suggestion a thread was owed while it was out of sight, now that it is open.
    pub(super) fn pay_assist(&mut self) {
        let Some(id) = self.state.selected.clone() else { return };
        if self.state.thread(&id).is_some_and(|t| t.assist_owed && !t.busy) {
            if let Some(t) = self.state.thread_mut(&id) {
                t.assist_owed = false;
            }
            self.assist(&id, None);
        }
    }

    /// The folds the editor remembers are saved with the rest of the state.
    pub(super) fn take_code_folds(&mut self) {
        // the open files, which one is in front, and the editor's switches
        let tabs = self.code.tab_memory();
        let front = self.code.file_front;
        let active = self.code.active;
        if tabs != self.state.code_tabs || (active, front) != (self.state.code_active, self.state.code_front) {
            // a caret that only moved is not worth a write by itself: it goes along with the next one
            let moved = !tabs.iter().map(|t| &t.0).eq(self.state.code_tabs.iter().map(|t| &t.0)) || (active, front) != (self.state.code_active, self.state.code_front);
            self.state.code_tabs = tabs;
            self.state.code_active = active;
            self.state.code_front = front;
            self.dirty |= moved;
        }
        // the scroll goes along with the files, like a caret that only moved
        self.state.code_scroll = self.code.scroll_memory();
        self.code.opts = self.state.editor;
        crate::code::set_editor_metrics(self.state.editor.font_size, self.state.editor.line_height);
        if std::mem::take(&mut self.code.fold_memory_dirty) {
            self.state.code_folds = self.code.fold_memory.clone();
            self.dirty = true;
        }
    }

    pub(super) fn save_soon(&mut self, force: bool) {
        if self.dirty && (force || self.last_save.elapsed() > Duration::from_secs(1)) {
            if let Err(e) = if force { store::save(&self.path, &self.state) } else { store::save_async(&self.path, &self.state) } {
                eprintln!("cannot save {}: {e}", self.path.display());
            }
            self.dirty = false;
            self.last_save = Instant::now();
        }
    }

    pub(super) fn connection_for_new(&self) -> Option<String> {
        if let Some(id) = self.state.bot.active().and_then(|bot| bot.connection.as_deref()) {
            // Never silently send a bot's prompt to another agent after a connection is removed.
            return self.state.connection(id).map(|c| c.id.clone());
        }
        // the one chosen in this run, else the one used last (also in an earlier run), else the first
        self.draft
            .new_connection
            .clone()
            .filter(|c| self.state.connection(c).is_some())
            .or_else(|| self.state.last_agent.clone().filter(|c| self.state.connection(c).is_some()))
            .or_else(|| self.state.connections.first().map(|c| c.id.clone()))
    }

    /// Puts a freshly opened session back to the mode, model and effort the user picked before. The agent
    /// answers each change with its new options, which the next one needs (the effort levels depend on the
    /// model), so they go one at a time: `restoring` holds, per thread, what is still to do, or nothing
    /// while the choices of the opened session have not arrived.
    pub(super) fn restore_choices(&mut self, id: &str) {
        let Some(entry) = self.restoring.remove(id) else { return };
        let mut queue = entry.unwrap_or_else(|| {
            let want = self.state.wanted_choices(id);
            [ChoiceKind::Model, ChoiceKind::Effort, ChoiceKind::Mode].into_iter().filter_map(|k| want.get(k).map(|v| (k, v.to_string()))).collect()
        });
        while !queue.is_empty() {
            let (kind, value) = queue.remove(0);
            let Some(c) = self.state.thread(id).and_then(|t| t.choices.get(kind)) else { continue };
            // already so, or no longer offered: nothing to change
            if c.current == value || !c.options.iter().any(|o| o.value == value) || !self.allows(kind, &c.options, &value) {
                continue;
            }
            let via = c.via.clone();
            self.backend.send(Cmd::SetChoice { thread: id.to_string(), kind, via, value });
            self.restoring.insert(id.to_string(), Some(queue));
            return;
        }
    }
}

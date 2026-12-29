//! Applying the `Action`s the views collected during a frame, and the agent app-control ops.

use super::*;

impl App {
    /// Carries out what the views asked for during the frame. One-liners are here; the longer
    /// ones are the `on_*` methods below.
    pub(super) fn apply(&mut self, action: Action) {
        self.dirty = true;
        match action {
            Action::NewThread => self.on_new_thread(None),
            Action::NewThreadIn(project) => self.on_new_thread(Some(project)),
            Action::StartIn(project) => {
                // the start page, its box ready, the project chosen; its agent is started behind it
                self.draft.new_project = Some(project.clone());
                match self.state.threads.iter().find(|t| t.start && self.state.visible_thread(t)).map(|t| t.id.clone()) {
                    Some(id) => {
                        self.state.selected = Some(id.clone());
                        self.set_target(&id, Some(Some(project)), None);
                    }
                    // none yet: `tend_start_thread` makes it
                    None => self.state.selected = None,
                }
                self.state.code_mode = false;
                self.pane_max = false;
                self.focus_box = true;
                self.dirty = true;
            }
            Action::PinProject(id) => {
                if let Some(pr) = self.state.projects.iter_mut().find(|p| p.id == id) {
                    pr.pinned = !pr.pinned;
                }
            }
            Action::EditProject(id) => self.on_edit_project(id),
            Action::RevealProject(id) => {
                if let Some(pr) = self.state.project(&id) {
                    crate::code::open_external(std::path::Path::new(&pr.path), true);
                }
            }
            Action::RemoveProject(id) => self.on_remove_project(&id),
            Action::Select(id) => {
                self.direct.select(None);
                if let Some(t) = self.state.thread(&id).filter(|t| !self.state.visible_thread(t)) {
                    let mut bots = self.state.bot.clone();
                    if let Some(owner) = &t.bot_id {
                        let Some(index) = bots.profiles.iter().position(|b| &b.id == owner) else { return };
                        bots.selected = index;
                        bots.enabled = true;
                        if bots.active().is_none() { return; }
                    } else {
                        bots.enabled = false;
                    }
                    self.switch_bots(bots);
                }
                if self.source_sidebar {
                    self.scm.clear_selection();
                }
                self.state.selected = Some(id);
            }
            Action::CloseThreadTab(id) => {
                if let Some(next) = self.state.close_thread_tab(&id) {
                    self.apply(Action::Select(next));
                }
                self.dirty = true;
            }
            Action::RenameRemoteThread(id) => self.edit_remote_thread(id, false),
            Action::DeleteThread(id) => {
                if self.state.thread(&id).is_some_and(|t| t.remote.is_some()) {
                    self.edit_remote_thread(id, true);
                } else {
                    self.on_delete_thread(id);
                }
            }
            Action::Stop(thread) => {
                self.backend.send(Cmd::Cancel { thread: thread.clone() });
                self.live_questions.remove(&thread);
                self.permission_notices.remove(&thread);
            }
            Action::Fork { thread, index } => self.on_fork(&thread, index),
            Action::SwitchAgent { thread, connection } => self.on_switch_agent(thread, &connection),
            Action::Rewind { thread, index } => self.on_rewind(thread, index),
            // needs the window context for the pictures: see `edit_send`
            Action::EditSend { .. } => {}
            Action::AttachMessage(text) => self.on_attach_message(&text),
            Action::SetChoice { thread, kind, via, value } => {
                // remembered, so that a reconnect or a restart goes on with it
                self.state.remember_choice(&thread, kind, &value);
                // a pick made while the old ones are still being put back wins over them
                self.restoring.remove(&thread);
                self.backend.send(Cmd::SetChoice { thread, kind, via, value });
            }
            Action::Answer { thread, req, option, label } => self.on_answer(thread, req, option, label),
            Action::SetPerm { thread, policy } => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.perm = policy;
                }
                // what already waits is answered by the new policy too
                self.answer_waiting(&thread);
            }
            Action::Send(thread) => self.send(&thread),
            Action::StartThread => {
                let (text, images) = (std::mem::take(&mut self.draft.text), std::mem::take(&mut self.draft.images));
                self.apply(Action::NewThread);
                (self.draft.text, self.draft.images) = (text, images);
                if let Some(id) = self.state.selected.clone() {
                    self.send(&id);
                }
            }
            Action::ToggleChanges => self.toggle_tab(Pane::Changes),
            Action::ToggleTerminal => self.toggle_tab(Pane::Terminal),
            Action::ToggleBrowser => self.toggle_tab(Pane::Browser),
            Action::TogglePane => {
                self.pane_open = self.source_diff_visible() || !self.pane_open;
                if self.source_sidebar {
                    self.scm.clear_selection();
                }
                self.pane_max = false;
            }
            Action::TogglePaneMax => self.pane_max = !self.pane_max,
            Action::OpenTab(pane) => self.show_tab(pane),
            Action::CloseTab(pane) => self.close_tab(pane),
            Action::TermRestart(thread, id) => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.terminals.retain(|x| x.id != id);
                }
                self.backend.send(Cmd::TermClose { thread: thread.clone(), id });
                self.new_terminal(&thread);
            }
            Action::NewTerminal(thread) => {
                self.pane_open = true;
                self.terminal_open = true;
                self.active = Pane::Terminal;
                self.new_terminal(&thread);
            }
            Action::SelectTerm(thread, id) => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    t.active_term = Some(id);
                }
                self.show_tab(Pane::Terminal);
            }
            Action::CloseTerm(thread, id) => self.on_close_term(thread, id),
            Action::TermInput { thread, id, data } => self.backend.send(Cmd::TermInput { thread, id, data }),
            Action::TermResize { thread, id, cols, rows } => self.backend.send(Cmd::TermResize { thread, id, cols, rows }),
            Action::RefreshDiff => self.want_diff = true,
            Action::ShowChanges(id) => {
                self.compare = Compare::Checkpoint(id);
                self.focus_file = None;
                self.show_chat_changes();
            }
            Action::ShowFile { checkpoint, path } => self.on_show_file(checkpoint, path),
            Action::ClearFocus => self.focus_file = None,
            Action::Compare(c) => {
                self.focus_file = None;
                self.compare = c;
                self.want_diff = true;
            }
            Action::Checkpoint(thread) => self.backend.send(Cmd::CreateCheckpoint { thread, label: "Manual checkpoint".into() }),
            Action::Compact(thread) => self.compact(thread),
            Action::AskRestore { thread, id, label } => self.confirm_restore = Some((thread, id, label)),
            Action::CancelRestore => self.confirm_restore = None,
            Action::ConfirmRestore => {
                if let Some((thread, checkpoint, _)) = self.confirm_restore.take() {
                    self.undone.insert(checkpoint.clone());
                    self.backend.send(Cmd::Restore { thread, checkpoint });
                }
            }
        }
    }

    /// A new thread on the connection for new ones, in `project` (the one chosen for new threads
    /// when `None`); the draft is cleared.
    fn on_new_thread(&mut self, project: Option<Option<String>>) {
        if let Some(c) = self.connection_for_new() {
            match project {
                None => {
                    let p = self.draft.new_project.clone().filter(|p| self.state.project(p).is_some());
                    self.state.new_thread(&c, p.as_deref());
                }
                Some(project) => {
                    self.state.new_thread(&c, project.as_deref());
                }
            }
            self.draft.text.clear();
            self.draft.images.clear();
            self.settings_open = false;
            self.source_sidebar = false;
            self.teams.open = false;
            self.devices_sidebar = false;
            self.state.code_mode = false;
            self.code.file_front = false;
            self.pane_max = false;
            self.focus_box = true;
        }
    }

    fn on_edit_project(&mut self, id: String) {
        if let Some(pr) = self.state.project(&id).cloned() {
            self.add_paths = pr.roots();
            self.add_project = pr;
            self.editing_project = Some(id);
            self.adding_project = true;
        }
    }

    fn on_remove_project(&mut self, id: &str) {
        if self.draft.new_project.as_deref() == Some(id) {
            self.draft.new_project = None;
        }
        if self.code.project.as_deref() == Some(id) {
            self.code.project = None;
        }
        self.state.delete_project(id);
    }

    fn on_delete_thread(&mut self, id: String) {
        // its sub-threads go with it: their agents are let go too
        let subs: Vec<String> = self.state.children_of(&id).map(|t| t.id.clone()).collect();
        for gone in subs.into_iter().chain([id.clone()]) {
            self.clear_completion_notice(&gone);
            self.live_questions.remove(&gone);
            self.permission_notices.remove(&gone);
            self.questions.remove(&gone);
            self.queue.remove(&gone);
            self.backend.send(Cmd::Forget { thread: gone.clone() });
            crate::local::drop_shells(&gone);
        }
        self.state.delete_thread(&id);
    }

    fn on_fork(&mut self, thread: &str, index: usize) {
        if let Some(id) = self.state.fork_at(thread, index) {
            self.draft = Draft::default();
            self.jump_bottom = true;
            self.dirty = true;
            self.save_soon(true);
            let _ = id;
        }
    }

    fn on_switch_agent(&mut self, thread: String, connection: &str) {
        if self.state.switch_connection(&thread, connection) {
            self.backend.send(Cmd::Close { thread: thread.clone() });
            // bring the new agent up at once (the reconnect machinery opens it)
            self.reconnect.insert(thread, (1, Instant::now()));
            self.dirty = true;
            self.save_soon(true);
        }
    }

    fn on_rewind(&mut self, thread: String, index: usize) {
        if let Some(text) = self.state.rewind_to(&thread, index) {
            self.backend.send(Cmd::Close { thread });
            self.draft.files = crate::runtime::attachments::files(&text);
            self.draft.snippets = Self::snippets_of_text(&text);
            self.draft.text = crate::runtime::attachments::strip(&text).trim().to_string();
            self.draft.images.clear();
            self.dirty = true;
            self.save_soon(true);
        }
    }

    /// Quotes a message in the box.
    fn on_attach_message(&mut self, text: &str) {
        let quoted: String = text.lines().map(|l| format!("> {l}\n")).collect();
        if !self.draft.text.is_empty() && !self.draft.text.ends_with('\n') {
            self.draft.text.push('\n');
        }
        self.draft.text.push_str(&quoted);
        self.draft.text.push('\n');
    }

    /// Answers the requests of `thread` that wait, as far as its permission policy allows.
    pub(super) fn answer_waiting(&mut self, thread: &str) {
        let Some(t) = self.state.thread(thread) else { return };
        let policy = t.perm;
        let todo: Vec<(String, String)> = t.items.iter().filter_map(|i| match i {
            Item::Permission { req, title, answer: None, options } if policy.allows(title) => {
                allow_option(options).map(|o| (req.clone(), o))
            }
            _ => None,
        }).collect();
        for (req, option) in todo {
            self.on_answer(thread.to_string(), req, Some(option), "Allowed automatically".into());
        }
    }

    /// The user answered a permission request: the card shows the answer, the agent gets it.
    fn on_answer(&mut self, thread: String, req: String, option: Option<String>, label: String) {
        if let Some(ids) = self.permission_notices.get_mut(&thread) {
            ids.retain(|id| id != &req);
        }
        let Some(t) = self.state.thread_mut(&thread) else { return };
        let Some(Item::Permission { answer, .. }) = t.items.iter_mut().rev()
            .find(|i| matches!(i, Item::Permission { req: r, .. } if r == &req)) else { return };
        if answer.is_some() { return; }
        *answer = Some(label);
        self.backend.send(Cmd::Answer { thread, req, option });
    }

    fn on_close_term(&mut self, thread: String, id: String) {
        if let Some(t) = self.state.thread_mut(&thread) {
            t.terminals.retain(|x| x.id != id);
            if t.active_term.as_deref() == Some(id.as_str()) {
                t.active_term = t.terminals.last().map(|x| x.id.clone());
            }
            if t.terminals.is_empty() {
                // closing the last shell closes the tab, and a shell is not started again by itself
                t.terminal_error = Some(String::new());
            }
        }
        self.backend.send(Cmd::TermClose { thread: thread.clone(), id });
        if self.state.thread(&thread).is_some_and(|t| t.terminals.is_empty()) {
            self.close_tab(Pane::Terminal);
            if !self.any_open() {
                self.pane_open = false;
            }
        }
    }

    fn on_show_file(&mut self, checkpoint: String, path: String) {
        self.compare = Compare::Checkpoint(checkpoint);
        self.focus_file = Some(path);
        self.show_chat_changes();
    }

    /// Carries out one operation of `appctl` for an agent. Everything here moves around the window or
    /// looks, except `spawn_thread`, which starts a sub-thread; nothing is changed or deleted.
    pub(super) fn run_agent_op(&mut self, thread: &str, op: &str, args: &serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let pane = |args: &serde_json::Value| match args["pane"].as_str().unwrap_or("") {
            "changes" => Ok(Pane::Changes),
            "terminal" => Ok(Pane::Terminal),
            "browser" => Ok(Pane::Browser),
            "simulator" => Ok(Pane::Simulator),
            "source" => Ok(Pane::Source),
            "file" => Ok(Pane::File),
            other => Err(format!("unknown pane {other:?}: use changes, terminal, browser, simulator or source")),
        };
        let panes = |s: &Self| {
            json!({"changes": s.changes_open, "terminal": s.terminal_open, "browser": s.browser_open, "simulator": s.sim_open, "source": s.source_open, "file": s.file_open, "side_panel_visible": s.pane_open,
                   "front": match s.active { Pane::Changes => "changes", Pane::Terminal => "terminal", Pane::Browser => "browser", Pane::Simulator => "simulator", Pane::Source => "source", Pane::File => "file" }})
        };
        match op {
            "state" => {
                let sel = self.state.selected.clone();
                let t = sel.as_deref().and_then(|id| self.state.thread(id));
                let project = t.and_then(|t| t.project.as_deref()).and_then(|p| self.state.project(p));
                Ok(json!({
                    "thread": sel, "title": t.map(|t| t.title.clone()), "busy": t.is_some_and(|t| t.busy),
                    "project": project.map(|p| json!({"id": p.id, "name": p.name, "path": p.path})),
                    "panes": panes(self),
                    "view": if self.state.code_mode { "code" } else { "chat" },
                    "message_box": self.draft.text,
                    "agents": self.state.connections.iter().map(|c| json!({"name": c.name, "agent": c.agent})).collect::<Vec<_>>(),
                    "threads": self.state.threads.iter().filter(|t| self.state.visible_thread(t)).take(40).map(|t| json!({"id": t.id, "title": t.title, "project": t.project})).collect::<Vec<_>>(),
                }))
            }
            "read_quota" => {
                let connections = self.state.connections.iter().map(|connection| {
                    let usage = self.agent_usage.entry(connection.id.clone()).or_default();
                    usage.use_link(&connection.link());
                    let live = usage.windows();
                    let windows = live.unwrap_or_else(|| self.state.limits.iter()
                        .find(|(id, _)| id == &connection.id)
                        .map_or(&[], |(_, windows)| windows.as_slice()));
                    json!({"id": connection.id, "name": connection.name,
                        "source": if live.is_some() { "snapshot" } else if windows.is_empty() { "unavailable" } else { "last_reported" },
                        "windows": windows})
                }).collect::<Vec<_>>();
                Ok(json!({"connections": connections}))
            }
            "open_pane" => {
                self.show_tab(pane(args)?);
                Ok(panes(self))
            }
            "close_pane" => {
                self.close_tab(pane(args)?);
                if !self.any_open() {
                    self.pane_open = false;
                }
                Ok(panes(self))
            }
            "select_thread" => {
                let id = args["id"].as_str().ok_or("\"id\" is required")?.to_string();
                if self.state.thread(&id).is_none_or(|t| !self.state.visible_thread(t)) {
                    return Err(format!("no thread {id}: see op \"state\" for the ids"));
                }
                if let Some(pr) = self.state.thread(&id).and_then(|t| t.project.clone()).filter(|p| self.state.project(p).is_some()) {
                    self.code.project = Some(pr);
                }
                self.code.file_front = false;
                self.apply(Action::Select(id.clone()));
                Ok(json!({"thread": id}))
            }
            "open_file" => {
                let path = args["path"].as_str().ok_or("\"path\" is required")?;
                let project = self.state.thread(thread).and_then(|t| t.project.clone()).or_else(|| self.code.project.clone());
                let root = project.and_then(|p| self.state.project(&p).map(|p| std::path::PathBuf::from(&p.path))).ok_or("this thread has no project folder")?;
                let full = if std::path::Path::new(path).is_absolute() { path.to_string() } else { root.join(path).to_string_lossy().into_owned() };
                let real = crate::local::resolve_in(&root, &full)?;
                if !real.is_file() {
                    return Err(format!("{path} is not a file"));
                }
                self.state.code_mode = true;
                self.code.open(&real);
                self.dirty = true;
                Ok(json!({"opened": real.to_string_lossy()}))
            }
            "prefill_prompt" => {
                let text = args["text"].as_str().ok_or("\"text\" is required")?;
                if args["append"].as_bool().unwrap_or(false) && !self.draft.text.is_empty() {
                    if !self.draft.text.ends_with('\n') {
                        self.draft.text.push('\n');
                    }
                    self.draft.text.push_str(text);
                } else {
                    self.draft.text = text.to_string();
                }
                // it is only put in the box: the user decides whether to send it
                Ok(json!({"message_box": self.draft.text}))
            }
            "spawn_thread" => {
                let prompt = args["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("\"prompt\" is required")?;
                let title = args["title"].as_str().unwrap_or("").trim();
                let caller = self.state.thread(thread).ok_or("this thread does not exist")?;
                if caller.parent.is_some() {
                    return Err("a sub-thread cannot open sub-threads: do the work here, or report back what is needed".into());
                }
                let running = self.state.children_of(thread).filter(|t| t.busy || t.connecting).count();
                if running >= MAX_RUNNING_CHILDREN {
                    return Err(format!("{running} sub-threads are still running: wait for some with thread_status before opening more"));
                }
                // another agent when asked for: by the name of its connection (or its id), else the thread's own
                let connection = match args["agent"].as_str().map(str::trim).filter(|a| !a.is_empty()) {
                    None => None,
                    Some(want) => {
                        let found = self.state.connections.iter().find(|c| c.id == want || c.name.eq_ignore_ascii_case(want)).or_else(|| self.state.connections.iter().find(|c| !c.agent.is_empty() && c.agent.eq_ignore_ascii_case(want)));
                        let names: Vec<&str> = self.state.connections.iter().map(|c| c.name.as_str()).collect();
                        Some(found.ok_or_else(|| format!("no agent {want:?}: use one of {names:?}"))?.id.clone())
                    }
                };
                let id = self.state.new_child_thread(thread, title, connection.as_deref()).ok_or("this thread does not exist")?;
                // the prompt goes out as if typed into the child's message box
                let (text, images, files, snippets) = (std::mem::take(&mut self.draft.text), std::mem::take(&mut self.draft.images), std::mem::take(&mut self.draft.files), std::mem::take(&mut self.draft.snippets));
                self.draft.text = prompt.to_string();
                self.send(&id);
                (self.draft.text, self.draft.images, self.draft.files, self.draft.snippets) = (text, images, files, snippets);
                if !title.is_empty() {
                    // the first message names a thread; an agent-given title wins
                    if let Some(t) = self.state.thread_mut(&id) {
                        t.title = title.to_string();
                    }
                }
                self.dirty = true;
                self.save_soon(true);
                Ok(json!({"id": id, "busy": true, "note": "working; read it with thread_status"}))
            }
            "list_projects" => Ok(json!(self.state.projects.iter().map(|p| json!({"id": p.id, "name": p.name, "path": p.path})).collect::<Vec<_>>())),
            "list_threads" => {
                let project = args["project"].as_str().map(str::trim).filter(|p| !p.is_empty());
                // a project by id or by name
                let project = match project {
                    Some(want) => Some(self.state.projects.iter().find(|p| p.id == want).or_else(|| self.state.projects.iter().find(|p| p.name.eq_ignore_ascii_case(want))).map(|p| p.id.clone()).ok_or_else(|| format!("no project {want:?}: see list_projects"))?),
                    None => None,
                };
                let limit = args["limit"].as_u64().unwrap_or(40).min(100) as usize;
                Ok(json!(self.state.threads.iter().rev().filter(|t| !t.start && t.parent.is_none() && project.as_deref().is_none_or(|p| t.project.as_deref() == Some(p))).take(limit)
                    .map(thread_summary).collect::<Vec<_>>()))
            }
            "read_thread" => {
                let id = args["id"].as_str().ok_or("\"id\" is required")?;
                let limit = args["limit"].as_u64().unwrap_or(20).min(100) as usize;
                let t = self.state.thread(id).ok_or_else(|| format!("no thread {id}: see list_threads"))?;
                let mut rows: Vec<serde_json::Value> = t.items.iter().filter_map(|i| match i {
                    crate::model::Item::User(x) => Some(match crate::runtime::attachments::bot_of(x) { Some((bot, said)) => json!({"from": "bot", "bot": bot, "text": said}), None => json!({"from": "user", "text": x}) }),
                    crate::model::Item::Agent(x) => Some(json!({"from": "agent", "text": x})),
                    _ => None,
                }).collect();
                let skip = rows.len().saturating_sub(limit);
                rows.drain(..skip);
                for r in &mut rows {
                    if let Some(x) = r["text"].as_str().filter(|x| x.chars().count() > MAX_REPLY_CHARS) {
                        r["text"] = json!(x.chars().take(MAX_REPLY_CHARS).collect::<String>() + "… (cut)");
                    }
                }
                Ok(json!({"id": t.id, "title": t.title, "project": t.project, "busy": t.busy || t.connecting, "messages": rows}))
            }
            "send_message" => {
                let text = args["text"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("\"text\" is required")?;
                let id = match args["id"].as_str().map(str::trim).filter(|i| !i.is_empty()) {
                    Some(id) => {
                        if id == thread {
                            return Err("this is the conversation you are in: just answer here".into());
                        }
                        let t = self.state.thread(id).ok_or_else(|| format!("no thread {id}: see list_threads"))?;
                        if t.busy || t.connecting {
                            return Err("that conversation is busy: try again when it has answered".into());
                        }
                        id.to_string()
                    }
                    None => {
                        let want = args["project"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("give \"id\" of a conversation, or \"project\" (its id or name) to write in that project")?;
                        // by id, else by name
                        let project = self.state.projects.iter().find(|p| p.id == want).or_else(|| self.state.projects.iter().find(|p| p.name.eq_ignore_ascii_case(want)))
                            .map(|p| p.id.clone()).ok_or_else(|| format!("no project {want:?}: see list_projects"))?;
                        // a project with conversations: the sender picks the one that fits the task (or asks for a new one)
                        let existing: Vec<serde_json::Value> = if args["new"].as_bool().unwrap_or(false) { Vec::new() } else {
                            self.state.threads.iter().rev().filter(|t| t.project.as_deref() == Some(project.as_str()) && t.bot_id.is_none() && t.parent.is_none()
                                && !t.start && t.remote.is_none() && t.id != thread).take(30).map(thread_summary).collect()
                        };
                        if !existing.is_empty() {
                            return Err(format!("this project already has conversations. Choose the one whose topic fits the task best and send again with its \"id\" (a \"busy\" one is answering: wait for it, or choose another); if none fits, send again with \"new\": true. Conversations, newest first: {}", serde_json::Value::Array(existing)));
                        }
                        {
                            {
                                let connection = match args["agent"].as_str().map(str::trim).filter(|a| !a.is_empty()) {
                                    Some(want) => self.state.connections.iter().find(|c| c.id == want || c.name.eq_ignore_ascii_case(want)).map(|c| c.id.clone()).ok_or_else(|| format!("no agent {want:?}"))?,
                                    None => self.state.thread(thread).map(|t| t.connection.clone()).ok_or("this thread does not exist")?,
                                };
                                let keep = self.state.selected.clone();
                                let id = self.state.new_thread(&connection, Some(&project));
                                if let Some(t) = self.state.thread_mut(&id) {
                                    t.bot_id = None;
                                }
                                self.state.selected = keep;
                                id
                            }
                        }
                    }
                };
                let (d_text, images, files, snippets) = (std::mem::take(&mut self.draft.text), std::mem::take(&mut self.draft.images), std::mem::take(&mut self.draft.files), std::mem::take(&mut self.draft.snippets));
                self.draft.text = text.to_string();
                // the conversation records who wrote it
                self.speaking_bot = self.state.thread_bot(thread).map(|b| b.name.trim().to_string());
                self.send(&id);
                self.speaking_bot = None;
                // what comes of it is reported back to the bot (see `report_to_bot`)
                if self.state.thread(&id).is_some_and(|t| t.bot_id.is_none()) && self.state.thread(thread).is_some_and(|t| t.bot_id.is_some()) {
                    if let Some(t) = self.state.thread_mut(&id) {
                        t.reported_to = Some(thread.to_string());
                    }
                }
                // a conversation a bot opened is named by what it was asked, until the agent has summed it up
                if let Some(t) = self.state.thread_mut(&id).filter(|t| (t.title == "New thread" || t.title.is_empty()) && !t.title_given) {
                    t.title = crate::model::title_from(text);
                }
                (self.draft.text, self.draft.images, self.draft.files, self.draft.snippets) = (d_text, images, files, snippets);
                self.dirty = true;
                self.save_soon(true);
                Ok(json!({"id": id, "note": "sent; read the answer later with read_thread"}))
            }
            "team_overview" => Ok(self.teams.agent_overview()),
            "read_issue" => self.teams.agent_issue(args["id"].as_u64().ok_or("\"id\" is required")?),
            "comment_issue" => {
                let id = args["id"].as_u64().ok_or("\"id\" is required")?;
                let body = args["body"].as_str().ok_or("\"body\" is required")?;
                // what a bot writes is marked as a bot's
                let body = match self.state.thread_bot(thread) {
                    Some(b) if !body.trim_start().starts_with(super::dm_assist::TAG) => format!("{} {}: {}", super::dm_assist::TAG, b.name.trim(), body.trim()),
                    _ => body.to_string(),
                };
                let session = self.account.session();
                self.teams.agent_comment(session, id, &body)
            }
            "dm_contacts" => Ok(self.direct.agent_contacts()),
            "dm_read" => self.direct.agent_read(args["peer"].as_u64().ok_or("\"peer\" is required")?, args["limit"].as_u64().unwrap_or(20).min(100) as usize),
            "dm_send" => {
                let text = args["text"].as_str().ok_or("\"text\" is required")?;
                // what a bot sends is marked as a bot's
                let text = match self.state.thread_bot(thread) {
                    Some(b) if !text.trim_start().starts_with(super::dm_assist::TAG) => format!("{} {}: {}", super::dm_assist::TAG, b.name.trim(), text.trim()),
                    _ => text.to_string(),
                };
                self.direct.agent_send(args["peer"].as_u64().ok_or("\"peer\" is required")?, &text)
            }
            "issue_draft" => self.teams.agent_issue_draft(args["id"].as_u64().ok_or("\"id\" is required")?, args["text"].as_str().ok_or("\"text\" is required")?),
            "find_person" => self.op_find_person(args),
            "set_person_note" => self.op_set_person_note(args),
            "dm_draft" => self.direct.agent_draft(args["peer"].as_u64().ok_or("\"peer\" is required")?, args["text"].as_str().ok_or("\"text\" is required")?),
            "ask_user" => {
                let text = args["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("\"text\" is required")?;
                let target = match args["id"].as_str().map(str::trim).filter(|i| !i.is_empty()) {
                    Some(id) => id.to_string(),
                    None => self.state.thread(thread).and_then(|t| t.serves.clone()).filter(|s| self.state.thread(s).is_some()).unwrap_or_else(|| thread.to_string()),
                };
                if self.state.thread(&target).is_none() {
                    return Err(format!("no thread {target}: see list_threads"));
                }
                let name = self.state.thread_bot(thread).map(|b| b.name.trim().to_string()).unwrap_or_else(|| "Agent".into());
                let for_source = self.state.thread(thread).is_some_and(|t| t.serves.as_deref() == Some(target.as_str()));
                if let Some(t) = self.state.thread_mut(thread) {
                    t.rounds = 0;
                    t.posted |= for_source;
                }
                self.hand_to_user(&target, &name, text);
                Ok(json!({"asked": target, "note": "the user has been told and will answer there"}))
            }
            "post_reply" => {
                let id = args["id"].as_str().ok_or("\"id\" is required")?;
                let text = args["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("\"text\" is required")?;
                if id == thread {
                    return Err("this is your own conversation: just answer here".into());
                }
                let name = self.state.thread_bot(thread).map(|b| b.name.trim().to_string()).unwrap_or_else(|| "Agent".into());
                let t = self.state.thread_mut(id).ok_or_else(|| format!("no thread {id}: see list_threads"))?;
                if t.busy || t.connecting {
                    return Err("that conversation is busy: try again when it has answered".into());
                }
                // the name is put in front; one the bot wrote itself is not said twice
                let text = text.trim_start().strip_prefix(&format!("**{name}**")).map(str::trim_start).filter(|t| !t.is_empty()).unwrap_or(text);
                t.items.push(crate::model::Item::Agent(format!("**{name}**\n\n{text}")));
                if let Some(me) = self.state.thread_mut(thread) {
                    me.rounds = 0;
                    // said where the task came from: the closing words are not copied there again
                    me.posted |= me.serves.as_deref() == Some(id);
                }
                self.dirty = true;
                self.save_soon(true);
                Ok(json!({"posted": id}))
            }
            "thread_status" => {
                let id = args["id"].as_str().ok_or("\"id\" is required")?;
                let t = self.state.children_of(thread).find(|t| t.id == id).ok_or_else(|| format!("no sub-thread {id} of this thread"))?;
                let busy = t.busy || t.connecting;
                let reply = t.last_reply();
                let reply: String = if reply.chars().count() > MAX_REPLY_CHARS { reply.chars().take(MAX_REPLY_CHARS).chain("… (cut)".chars()).collect() } else { reply };
                Ok(json!({"id": t.id, "title": t.title, "busy": busy, "reply": if busy { None } else { Some(reply) }, "problem": if busy { None } else { t.last_failure() }}))
            }
            other => self.run_more_op(thread, other, args).unwrap_or_else(|| Err(format!("unknown operation {other:?}"))),
        }
    }
}

/// A conversation as an agent chooses among them: what it is about (title, how it began, the last thing said)
/// and whether it is answering now.
fn thread_summary(t: &crate::model::Thread) -> serde_json::Value {
    use crate::model::Item;
    let line = |s: &str| -> String {
        let plain = crate::runtime::attachments::display(s);
        let first = plain.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        if first.chars().count() > 140 { first.chars().take(140).collect::<String>() + "…" } else { first.to_string() }
    };
    let first = t.items.iter().find_map(|i| if let Item::User(s) = i { Some(line(s)) } else { None });
    let last = t.items.iter().rev().find_map(|i| match i { Item::User(s) | Item::Agent(s) => Some(line(s)), _ => None });
    serde_json::json!({"id": t.id, "title": t.title, "project": t.project, "busy": t.busy || t.connecting, "started_with": first, "last_message": last, "updated": t.last_message_at})
}

/// How many sub-threads of one thread may work at the same time.
pub(super) const MAX_RUNNING_CHILDREN: usize = 5;
/// The longest reply of a sub-thread that is handed back to the agent that opened it.
const MAX_REPLY_CHARS: usize = 20_000;

impl App {
    /// Shrinks the context of a thread: the agent's own /compact when it has one, else a summary
    /// that the next session starts from.
    pub(super) fn compact(&mut self, thread: String) {
        let Some(t) = self.state.thread(&thread) else { return };
        if !t.live || t.busy {
            return;
        }
        if t.commands.iter().any(|(name, _)| name == "compact") {
            // the agent compacts its own context
            self.state.push_user(&thread, "/compact");
            self.backend.send(Cmd::Prompt { thread, text: "/compact".into(), images: vec![] });
        } else {
            // no such command: have it write a summary, then continue in a fresh session that starts from it
            let ask = "请总结到目前为止我们的对话，使得仅凭这份摘要就能继续工作：包括目标、已做的决定、改动过的文件、当前进展和下一步计划。要简明，但保留继续工作所需的全部细节。只回复摘要本身，不要调用任何工具。";
            self.compacting.insert(thread.clone());
            self.state.push_user(&thread, "Compact context");
            self.backend.send(Cmd::Prompt { thread, text: ask.into(), images: vec![] });
        }
    }
}

/// The option that lets a tool call run once (or, failing that, always).
pub(super) fn allow_option(options: &[crate::model::OptionRow]) -> Option<String> {
    options.iter().find(|o| o.kind == "allow_once").or_else(|| options.iter().find(|o| o.kind == "allow_always")).map(|o| o.id.clone())
}

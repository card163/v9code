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
                match self.state.threads.iter().find(|t| t.start).map(|t| t.id.clone()) {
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
            Action::Select(id) => self.state.selected = Some(id),
            Action::DeleteThread(id) => self.on_delete_thread(id),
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
            Action::SetChoice { thread, kind, via, value } => self.backend.send(Cmd::SetChoice { thread, kind, via, value }),
            Action::Answer { thread, req, option, label } => self.on_answer(thread, req, option, label),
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
                self.pane_open = !self.pane_open;
                self.pane_max = false;
            }
            Action::TogglePaneMax => self.pane_max = !self.pane_max,
            Action::OpenTab(pane) => self.show_tab(pane),
            Action::OpenSource(project) => {
                self.scm_project = Some(project.clone());
                // the pane belongs to a thread: with none open, the project's latest one
                if self.state.selected.as_ref().is_none_or(|s| self.state.thread(s).is_none()) {
                    if let Some(id) = self.state.threads.iter().rev().find(|t| t.project.as_deref() == Some(project.as_str())).map(|t| t.id.clone()) {
                        self.apply(Action::Select(id));
                    }
                }
                self.show_tab(Pane::Source);
            }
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
        self.clear_completion_notice(&id);
        self.live_questions.remove(&id);
        self.permission_notices.remove(&id);
        self.questions.remove(&id);
        self.backend.send(Cmd::Forget { thread: id.clone() });
        crate::local::drop_shells(&id);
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

    /// The user answered a permission request: the card shows the answer, the agent gets it.
    fn on_answer(&mut self, thread: String, req: String, option: Option<String>, label: String) {
        if let Some(ids) = self.permission_notices.get_mut(&thread) {
            ids.retain(|id| id != &req);
        }
        if let Some(t) = self.state.thread_mut(&thread) {
            for i in &mut t.items {
                if let Item::Permission { req: r, answer, .. } = i {
                    if *r == req {
                        *answer = Some(label.clone());
                    }
                }
            }
        }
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
        // an old conversation has no connection; the diff is read from the agent's machine
        if let Some(id) = self.state.selected.clone() {
            if self.state.thread(&id).is_some_and(|t| !t.live && !t.connecting) && !self.reconnect.contains_key(&id) {
                self.reconnect.insert(id, (1, Instant::now()));
            }
        }
    }

    /// Carries out one operation of `appctl` for an agent. Everything here only moves around the
    /// window; nothing is sent, changed or deleted.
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
                    "threads": self.state.threads.iter().take(40).map(|t| json!({"id": t.id, "title": t.title, "project": t.project})).collect::<Vec<_>>(),
                }))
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
                if self.state.thread(&id).is_none() {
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
            other => Err(format!("unknown operation {other:?}")),
        }
    }
}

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

//! Opening, closing and switching the tabs of the right-hand pane, and what opening them starts.

use super::*;

impl App {
    pub(super) fn show_chat_changes(&mut self) {
        // The changes pane is only rendered in chat, even when chat is visible in Code.
        if self.state.code_mode {
            self.state.code_mode = false;
            self.prev_pane_open = false;
            self.dirty = true;
        }
        self.show_tab(Pane::Changes);
        self.pane_max = true;
        // Diffs for saved conversations are read after reconnecting to the agent.
        if let Some(id) = self.state.selected.clone() {
            if self.state.thread(&id).is_some_and(|t| !t.live && !t.connecting) {
                self.reconnect.entry(id).or_insert_with(|| (1, Instant::now()));
            }
        }
    }

    /// Opens a tab (if it is not open), brings it to the front and shows the pane.
    pub(super) fn show_tab(&mut self, pane: Pane) {
        if self.source_sidebar {
            self.scm.clear_selection();
        }
        self.pane_open = true;
        self.active = pane;
        match pane {
            Pane::Changes => {
                self.changes_open = true;
                self.want_diff = true;
            }
            Pane::Terminal => {
                self.terminal_open = true;
                if let Some(id) = self.state.selected.clone() {
                    self.start_terminal(&id);
                }
            }
            Pane::Browser => self.browser_open = true,
            Pane::Simulator => self.sim_open = true,
            Pane::Source => {
                self.source_sidebar = false;
                self.source_open = true;
            }
            Pane::File => self.file_open = true,
        }
    }

    pub(super) fn is_open(&self, pane: Pane) -> bool {
        match pane {
            Pane::Changes => self.changes_open,
            Pane::Terminal => self.terminal_open,
            Pane::Browser => self.browser_open,
            Pane::Simulator => self.sim_open,
            Pane::Source => self.source_open,
            Pane::File => self.file_open,
        }
    }

    pub(super) fn any_open(&self) -> bool {
        self.changes_open || self.terminal_open || self.browser_open || self.sim_open || self.source_open || self.file_open
    }

    pub(super) fn close_tab(&mut self, pane: Pane) {
        match pane {
            Pane::Changes => self.changes_open = false,
            Pane::Terminal => self.terminal_open = false,
            Pane::Browser => self.browser_open = false,
            Pane::Simulator => self.sim_open = false,
            Pane::Source => self.source_open = false,
            Pane::File => {
                self.file_open = false;
                self.file_win = None;
                self.side_file = None;
            }
        }
        if self.active == pane {
            // fall back to another open tab
            if let Some(other) = [Pane::Changes, Pane::Terminal, Pane::Browser, Pane::Simulator, Pane::Source, Pane::File].into_iter().find(|p| self.is_open(*p)) {
                self.active = other;
            }
        }
    }

    /// The keyboard shortcuts: show the tab, or close it when it is already in front.
    pub(super) fn toggle_tab(&mut self, pane: Pane) {
        let open = self.is_open(pane);
        if self.pane_open && !self.source_diff_visible() && open && self.active == pane {
            self.close_tab(pane);
            if !self.any_open() {
                self.pane_open = false;
            }
        } else {
            self.show_tab(pane);
        }
    }

    pub(super) fn start_terminal(&mut self, thread: &str) {
        let Some(t) = self.state.thread_mut(thread) else { return };
        if t.live && t.terminals.is_empty() && !t.term_starting {
            t.terminal_error = None;
            t.term_starting = true;
            self.backend.send(Cmd::TermOpen { thread: thread.to_string(), cols: 80, rows: 24 });
        }
    }

    /// Starts one more shell for the thread; it shows as a new tab when it is up.
    pub(super) fn new_terminal(&mut self, thread: &str) {
        let Some(t) = self.state.thread_mut(thread) else { return };
        if t.live {
            t.terminal_error = None;
            self.backend.send(Cmd::TermOpen { thread: thread.to_string(), cols: 80, rows: 24 });
        }
    }

    /// The checkpoint id to diff from; `None` is HEAD.
    fn compare_id(&self, thread: &str) -> Option<String> {
        match &self.compare {
            Compare::Head => None,
            Compare::Checkpoint(id) => Some(id.clone()),
            Compare::Latest => self.state.thread(thread).and_then(|t| t.checkpoints.last()).map(|c| c.id.clone()),
        }
    }

    pub(super) fn request_diff(&mut self) {
        let Some(id) = self.state.selected.clone() else {
            self.want_diff = false;
            return;
        };
        // a thread that is still connecting is asked again once it is live
        self.want_diff = self.state.thread(&id).is_some_and(|t| !t.live && (t.connecting || self.reconnect.contains_key(&id)));
        if self.state.thread(&id).is_some_and(|t| t.live) {
            self.backend.send(Cmd::Checkpoints { thread: id.clone() });
            let from = self.compare_id(&id);
            self.backend.send(Cmd::Diff { thread: id, from, to: None });
        }
    }
}

//! How an event from the backend changes the state.

use super::*;

impl State {
    /// Takes in what the backend reported about a thread.
    pub fn apply(&mut self, ev: Event) {
        match ev {
            Event::Plugins { thread, list } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.plugins = list;
                }
            }
            Event::TakesImages { thread, yes } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.takes_images = Some(yes);
                }
            }
            Event::Opened { thread, session, restored } => self.on_opened(&thread, session, restored),
            Event::OpenFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.live = false;
                    t.term_starting = false;
                    t.connecting = false;
                    t.busy = false;
                    t.alert(&error);
                }
            }
            Event::Closed { thread } => self.on_closed(&thread),
            Event::Done { thread, result } => self.on_done(&thread, result),
            Event::Completion { .. } => {}
            Event::Assist { thread, title, next, .. } => self.on_assist(&thread, title, next),
            Event::TurnChanges { thread, checkpoint, files } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if !files.is_empty() {
                        t.items.push(Item::Changes { checkpoint, files });
                    }
                }
            }
            Event::Permission { thread, req, title, options } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.items.push(Item::Permission { req, title, options, answer: None });
                }
            }
            Event::Update { thread, update } => self.on_update(&thread, update),
            Event::Choices { thread, choices } => self.on_choices(&thread, choices),
            Event::ChoiceSet { thread, kind, value } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.choices.set_current(kind, &value);
                }
            }
            Event::ChoiceFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.alert(&error);
                }
            }
            Event::Checkpoints { thread, list } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.checkpoints = list;
                }
            }
            Event::CheckpointCreated { thread, checkpoint } => {
                if let Some(t) = self.thread_mut(&thread) {
                    if t.checkpoints.iter().all(|c| c.id != checkpoint.id) {
                        t.checkpoints.push(checkpoint);
                    }
                }
            }
            Event::TermOpened { thread, id, rows, cols, name } => self.on_term_opened(&thread, id, rows, cols, name),
            Event::TermReveal { .. } | Event::AgentUi { .. } | Event::Fetched { .. } => {}
            Event::TermFailed { thread, error } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.terminal_error = Some(error);
                    t.term_starting = false;
                }
            }
            Event::TermOutput { thread, id, data } => {
                if let Some(term) = self.thread_mut(&thread).and_then(|t| t.terminals.iter_mut().find(|t| t.id == id)) {
                    term.feed(&data);
                }
            }
            Event::TermExit { thread, id, code } => {
                if let Some(term) = self.thread_mut(&thread).and_then(|t| t.terminals.iter_mut().find(|t| t.id == id)) {
                    term.exit = Some(code);
                }
            }
            Event::Diff { thread, result } => {
                if let Some(t) = self.thread_mut(&thread) {
                    t.diff = Some(result);
                }
            }
            Event::Restored { thread, result } => self.on_restored(&thread, result),
        }
    }

    /// The session is open (or was taken up again).
    fn on_opened(&mut self, thread: &str, session: String, restored: Option<bool>) {
        if let Some(t) = self.thread_mut(thread) {
            t.live = true;
            t.recovering = false;
            t.connecting = false;
            t.session = Some(session);
            // only worth saying when there is history to forget
            let has_history = t.items.iter().any(|i| !matches!(i, Item::Notice(_)));
            if restored == Some(false) && has_history {
                t.alert("The agent could not restore the earlier session, so this is a new one: it does not remember the messages above.");
            }
        }
    }

    fn on_closed(&mut self, thread: &str) {
        if let Some(t) = self.thread_mut(thread) {
            if t.live || t.connecting {
                t.alert("The connection closed.");
            }
            t.live = false;
            t.recovering = false;
            t.term_starting = false;
            t.connecting = false;
            t.busy = false;
        }
    }

    /// A turn ended: how long it took, how it ended.
    fn on_done(&mut self, thread: &str, result: Result<String, String>) {
        if let Some(t) = self.thread_mut(thread) {
            let was_busy = t.busy;
            t.busy = false;
            if let Some(started) = t.turn_started.take() {
                let from = t.items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |i| i + 1);
                if t.items[from..].iter().any(|i| matches!(i, Item::Tool(_) | Item::Thought(_))) {
                    t.items.insert(from, Item::Elapsed(started.elapsed().as_secs()));
                }
            }
            match result {
                Ok(reason) if reason == "cancelled" => t.items.push(Item::Notice("Stopped.".into())),
                Ok(_) => {
                    if let Some(summary) = turn_summary(&t.items) {
                        t.items.push(Item::Agent(summary));
                    }
                }
                Err(e) => t.alert(&e),
            }
            if was_busy && t.bot_id.is_some() && t.parent.is_none() && t.remote.is_none()
                && t.items.iter().rev().take_while(|i| !matches!(i, Item::User(_)))
                    .any(|i| matches!(i, Item::Agent(text) if !text.trim().is_empty())) {
                t.unread_replies = t.unread_replies.saturating_add(1);
                t.record_message_time();
            }
        }
    }

    /// The agent's side session answered: a title, and a guess at the next message.
    fn on_assist(&mut self, thread: &str, title: Option<String>, next: Option<String>) {
        if let Some(t) = self.thread_mut(thread) {
            if let Some(title) = title.filter(|_| !t.title_given) {
                t.title = title.chars().take(40).collect();
            }
            // an answer that arrives after the user has moved on is stale
            // (a title-only answer carries no guess and leaves the suggestion alone)
            if !t.busy && next.is_some() {
                t.suggestion = next.map(|n| n.chars().take(120).collect());
            }
        }
    }

    /// A streamed update of the session: text, tool calls, plans, usage, modes.
    fn on_update(&mut self, thread: &str, update: Update) {
        let mut added = 0;
        let mut new_limits: Option<(String, Vec<QuotaWindow>)> = None;
        if let Some(t) = self.thread_mut(thread) {
            match update {
                Update::CurrentMode(id) => t.choices.set_current(ChoiceKind::Mode, &id),
                Update::ConfigOptions(c) => t.choices = c,
                Update::Commands(c) => t.commands = c,
                Update::Usage { used, size, limits } => {
                    if !limits.is_empty() {
                        let key = t.connection.clone();
                        new_limits = Some((key, limits.iter().map(|l| QuotaWindow { window: l.window.clone(), used: l.used, resets_at: l.resets_at }).collect()));
                    }
                    t.usage = (size > 0).then_some((used, size));
                    // a report that is smaller than the last one (compaction, a new session) adds nothing
                    // the first report of a resumed thread is only its starting point
                    let add = if t.last_used == 0 && t.spent > 0 { 0 } else { used.saturating_sub(t.last_used) };
                    t.last_used = used;
                    t.spent += add;
                    added = add;
                }
                other => {
                    if matches!(&other, Update::AgentText(text) if !text.trim().is_empty()) {
                        t.record_message_time();
                    }
                    apply_update(&mut t.items, other);
                }
            }
        }
        self.add_daily(added);
        if let Some((key, windows)) = new_limits {
            if let Some((_, current)) = self.limits.iter_mut().find(|(id, _)| *id == key) {
                current.retain(|old| !windows.iter().any(|window| window.window == old.window));
                current.extend(windows);
                current.sort_by_key(|window| window.resets_at);
            } else {
                self.limits.push((key, windows));
            }
        }
    }

    /// What the agent offers to pick.
    fn on_choices(&mut self, thread: &str, choices: Choices) {
        if let Some(t) = self.thread_mut(thread) {
            t.choices = choices;
        }
    }

    /// A shell of the terminal panel opened (or the agent named one that was already there).
    fn on_term_opened(&mut self, thread: &str, id: String, rows: u16, cols: u16, name: Option<String>) {
        if let Some(t) = self.thread_mut(thread) {
            match t.terminals.iter_mut().find(|x| x.id == id) {
                Some(x) => x.name = name.or(x.name.take()),
                None => {
                    let mut term = Terminal::new(id.clone(), rows, cols);
                    term.name = name;
                    t.terminals.push(term);
                }
            }
            t.active_term = Some(id);
            t.terminal_error = None;
            t.term_starting = false;
        }
    }

    /// A restore to a checkpoint ended.
    fn on_restored(&mut self, thread: &str, result: Result<String, String>) {
        if let Some(t) = self.thread_mut(thread) {
            t.restore_note = Some(match result {
                Ok(m) => m,
                Err(e) => format!("Restore failed: {e}"),
            });
            // a failed restore may have moved nothing, a successful one changed every list
            t.diff = None;
        }
    }
}

pub(super) fn apply_update(items: &mut Vec<Item>, update: Update) {
    match update {
        Update::AgentText(t) => match items.last_mut() {
            Some(Item::Agent(s)) => s.push_str(&t),
            _ => items.push(Item::Agent(t)),
        },
        Update::AgentThought(t) => match items.last_mut() {
            Some(Item::Thought(s)) => s.push_str(&t),
            _ => items.push(Item::Thought(t)),
        },
        Update::UserText(_) | Update::Usage { .. } | Update::Commands(_) | Update::CurrentMode(_) | Update::ConfigOptions(_) | Update::Other(_) => {}
        Update::ToolCall(c) => items.push(Item::Tool(ToolItem {
            context: c.context,
            id: c.id,
            title: c.title,
            kind: c.kind,
            status: if c.status.is_empty() { "pending".into() } else { c.status },
            text: c.text,
        })),
        Update::ToolCallUpdate { id, title, status, text, context } => {
            let found = items.iter_mut().rev().find_map(|i| match i {
                Item::Tool(t) if t.id == id => Some(t),
                _ => None,
            });
            if let Some(t) = found {
                if context.purpose.is_some() { t.context.purpose = context.purpose; }
                if context.target.is_some() { t.context.target = context.target; }
                if let Some(v) = title {
                    t.title = v;
                }
                if let Some(v) = status {
                    t.status = v;
                }
                if let Some(v) = text {
                    t.text = v;
                }
            }
        }
        Update::Plan(rows) => {
            let rows: Vec<PlanRow> = rows.into_iter().map(|r| PlanRow { content: r.content, status: r.status }).collect();
            // a plan belongs to one turn: update the one after the last user message, never an earlier turn's
            let turn = items.iter().rposition(|i| matches!(i, Item::User(_))).map_or(0, |n| n + 1);
            match items[turn..].iter_mut().rev().find(|i| matches!(i, Item::Plan(_))) {
                Some(slot) => *slot = Item::Plan(rows),
                None => items.push(Item::Plan(rows)),
            }
        }
    }
}

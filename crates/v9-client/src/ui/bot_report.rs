//! A bot's messages into other conversations are followed. When the turn they started ends, what came of it
//! goes back to the bot, in its own conversation, so that it decides the next step. A bot that cannot decide,
//! or goes round in circles, hands the decision to the user.

use super::*;

/// How a conversation's turn ended.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum End {
    Finished,
    Stopped,
    Failed,
}

/// How many reports a bot is given for one task before the user is asked (a bot writing and reading in circles).
pub(super) const MAX_ROUNDS: u8 = 8;
/// The most of an answer that is handed back.
const REPORT_CHARS: usize = 6000;

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() > max { text.chars().take(max).collect::<String>() + "… (cut)" } else { text.to_string() }
}

impl App {
    /// The conversation `id` has stopped. If a bot wrote into it, the bot gets the outcome.
    pub(super) fn report_to_bot(&mut self, id: &str) {
        let Some(t) = self.state.thread(id).filter(|t| !t.busy && !t.connecting) else { return };
        let Some(sender) = t.reported_to.clone() else { return };
        let (title, answer, problem) = (t.title.clone(), cut(&t.last_reply(), REPORT_CHARS), t.last_failure().map(str::to_owned));
        let asked = self.questions.get(id).map(|q| cut(&q.text, 2000));
        if let Some(t) = self.state.thread_mut(id) {
            t.reported_to = None;
        }
        let Some(from) = self.state.thread(&sender).filter(|s| s.bot_id.is_some()) else {
            // the bot (or its conversation) is gone: the user is told
            let said = if answer.is_empty() { problem.unwrap_or_default() } else { answer };
            self.hand_to_user(id, "Bot", &format!("{title}: {said}"));
            return;
        };
        let (rounds, name, source) = (from.rounds, self.state.thread_bot(&sender).map(|b| b.name.trim().to_string()).unwrap_or_default(), from.serves.clone().filter(|s| self.state.thread(s).is_some()));
        let target = source.unwrap_or_else(|| id.to_string());
        if rounds >= MAX_ROUNDS {
            let note = format!("I have gone back and forth {rounds} times on this and stop here for you to decide. The last answer in \"{title}\": {}", if answer.is_empty() { problem.unwrap_or_else(|| "(none)".into()) } else { answer });
            self.hand_to_user(&target, &name, &note);
            return;
        }
        if let Some(s) = self.state.thread_mut(&sender) {
            s.rounds = rounds + 1;
        }
        let mut report = format!("Report on the conversation you wrote into: \"{title}\" (id {id}). Its turn has ended.\n");
        if answer.is_empty() {
            report.push_str("\nIt said nothing.\n");
        } else {
            report.push_str(&format!("\nIts answer:\n{answer}\n"));
        }
        if let Some(p) = &problem {
            report.push_str(&format!("\nSomething went wrong there: {p}\n"));
        }
        if let Some(q) = &asked {
            report.push_str(&format!("\nIt is asking a question that is still open:\n{q}\n"));
        }
        report.push_str(&format!(
            "\nDecide the next step: write into it again (send_message {{id: \"{id}\", text}}), or if the task is done give the result in your last message (it is put into the user's conversation for you). \
             If you cannot decide, call ask_user {{text}} and the user takes over. (Report {} of {MAX_ROUNDS} for this task.)",
            rounds + 1
        ));
        self.say_in(&sender, report);
    }

    /// Puts text into a conversation as a message of the user's box: at once when its agent is free, else once it is.
    pub(super) fn say_in(&mut self, thread: &str, text: String) {
        if self.state.thread(thread).is_some_and(|t| t.busy || t.connecting) {
            self.queue.entry(thread.to_string()).or_default().push((text, Vec::new()));
            return;
        }
        let (files, images, snippets) = (std::mem::take(&mut self.draft.files), std::mem::take(&mut self.draft.images), std::mem::take(&mut self.draft.snippets));
        let saved = std::mem::replace(&mut self.draft.text, text);
        self.send(thread);
        self.draft.text = saved;
        (self.draft.files, self.draft.images, self.draft.snippets) = (files, images, snippets);
    }

    /// The user is asked to take over: the question goes into their conversation under the bot's name, and they are told.
    pub(super) fn hand_to_user(&mut self, thread: &str, bot: &str, text: &str) {
        let Some(t) = self.state.thread_mut(thread) else { return };
        t.items.push(Item::Agent(format!("**{bot}**\n\n❓ {text}")));
        t.unread_replies += 1;
        self.push_notice(Some(thread), Some(bot.to_string()), cut(text, 200));
        self.dirty = true;
        self.save_soon(true);
    }

    /// Whether a bot's own conversation is on a task: its agent is working, or what it waits for is on the way (a
    /// conversation it wrote into has not ended, or a report is waiting for it).
    pub(super) fn mission_active(&self, bot_thread: &str) -> bool {
        self.state.thread(bot_thread).is_some_and(|t| t.busy || t.connecting)
            || self.state.threads.iter().any(|t| t.reported_to.as_deref() == Some(bot_thread))
            || self.queue.get(bot_thread).is_some_and(|q| !q.is_empty())
    }

    /// Gives a bot a task for the conversation `source`; its answer goes back there.
    pub(super) fn start_mission(&mut self, bot_thread: &str, source: &str, message: String) {
        if let Some(t) = self.state.thread_mut(bot_thread) {
            t.serves = Some(source.to_string());
            t.rounds = 0;
            t.posted = false;
            t.watching = false;
        }
        self.say_in(bot_thread, message);
    }

    /// The next task of a bot that has none now, if one waited.
    fn next_mission(&mut self, bot_thread: &str) {
        if self.mission_active(bot_thread) {
            return;
        }
        if let Some((message, source)) = self.missions.get_mut(bot_thread).and_then(|q| q.pop_front()) {
            self.start_mission(bot_thread, &source, message);
        }
        self.missions.retain(|_, q| !q.is_empty());
    }

    /// A turn of a bot's own conversation has ended. When that is the end of its task (nothing it started is still
    /// out), what it said last goes to the conversation the task came from, as the bot's message, unless it has
    /// said it there already (post_reply, ask_user) or the same words are already there. A task that failed is
    /// handed to the user; one the user stopped says nothing.
    pub(super) fn finish_bot_turn(&mut self, id: &str, end: End) {
        let Some(t) = self.state.thread(id).filter(|t| t.bot_id.is_some() && !t.busy && !t.connecting) else { return };
        let Some(source) = t.serves.clone() else {
            self.next_mission(id);
            return;
        };
        if self.mission_active(id) {
            // still waiting for what it wrote into other conversations
            return;
        }
        let name = self.state.thread_bot(id).map(|b| b.name.trim().to_string()).unwrap_or_default();
        let (reply, problem) = (t.last_reply(), t.last_failure().map(str::to_owned));
        let (posted, watching) = (t.posted, t.watching);
        if let Some(t) = self.state.thread_mut(id) {
            t.serves = None;
            t.posted = false;
            t.watching = false;
        }
        if !posted && self.state.thread(&source).is_some() {
            match end {
                // listening in: nothing to add (PASS), a failure or a stop leave no trace in the conversation
                _ if watching && (end != End::Finished || super::resident::is_pass(&reply)) => {}
                End::Finished if !reply.trim().is_empty() => self.say_for_bot(&source, &name, reply.trim()),
                End::Failed => self.hand_to_user(&source, &name, &problem.unwrap_or_else(|| tr("I could not finish this task.").to_string())),
                _ => {}
            }
        }
        self.next_mission(id);
    }

    /// Puts a bot's words into a conversation under its name (as post_reply does), once.
    fn say_for_bot(&mut self, thread: &str, bot: &str, text: &str) {
        let selected = self.state.selected.as_deref() == Some(thread);
        let Some(t) = self.state.thread_mut(thread) else { return };
        let header = format!("**{bot}**");
        let said = t.items.iter().rev().take(30).any(|i| matches!(i, Item::Agent(a) if a.trim_start().strip_prefix(header.as_str()).is_some_and(|rest| rest.trim() == text)));
        if said {
            return;
        }
        t.items.push(Item::Agent(format!("{header}\n\n{text}")));
        if !selected {
            t.unread_replies += 1;
            self.push_notice(Some(thread), Some(bot.to_string()), cut(text, 200));
        }
        self.dirty = true;
        self.save_soon(true);
    }
}

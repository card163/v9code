//! Bots that stay in a conversation. A bot the user (or the bot itself) has made a resident of a conversation
//! listens in: when a turn of the conversation ends it is shown what was said and may chime in without being
//! named with an @, or say nothing. It costs a turn of the bot each time, so it is bounded: a bot that is busy is
//! skipped, a bot waits between two turns, and bots never answer each other in circles.

use super::*;
use super::bot_report::End;
use super::send::mentioned_bots;

/// The least time between two listening turns of one bot in one conversation.
const COOLDOWN: Duration = Duration::from_secs(20);
/// How many messages in a row a conversation may get from bots, with nobody having written in between.
const MAX_BOT_RUN: usize = 2;
const KEEP: usize = 12;
const CAP: usize = 1500;

/// The last messages of a conversation as plain lines for a bot.
pub(super) fn transcript(t: &crate::model::Thread) -> Vec<String> {
    let cut = |x: &str| -> String { if x.chars().count() > CAP { x.chars().take(CAP).collect::<String>() + "…" } else { x.to_string() } };
    let mut rows: Vec<String> = t.items.iter().filter_map(|i| match i {
        Item::User(x) => Some(match crate::runtime::attachments::bot_of(x) { Some((bot, said)) => format!("{bot} (a bot): {}", cut(said)), None => format!("User: {}", cut(x)) }),
        Item::Agent(x) => Some(format!("Assistant: {}", cut(x))),
        _ => None,
    }).collect();
    rows.drain(..rows.len().saturating_sub(KEEP));
    rows
}

/// Whether a closing message means "I have nothing to add".
pub(super) fn is_pass(reply: &str) -> bool {
    let w = reply.trim().trim_matches(|c: char| !c.is_alphanumeric());
    w.is_empty() || w.eq_ignore_ascii_case("pass")
}

impl App {
    /// The bot's own conversation (the one it last had, else a new one made on a connection).
    pub(super) fn bot_thread_for(&mut self, bot: &str, project: Option<&str>, connection: &str) -> String {
        let Some(profile) = self.state.bot.profiles.iter().find(|b| b.id == bot).cloned() else { return String::new() };
        let last = profile.last_thread.clone().filter(|l| self.state.thread(l).is_some_and(|t| t.bot_id.as_deref() == Some(bot) && t.remote.is_none() && !t.start));
        if let Some(l) = last {
            return l;
        }
        let connection = profile.connection.clone().filter(|c| self.state.connection(c).is_some()).unwrap_or_else(|| connection.to_string());
        let new = self.state.new_thread(&connection, project);
        if let Some(t) = self.state.thread_mut(&new) {
            t.bot_id = Some(bot.to_string());
        }
        if let Some(b) = self.state.bot.profiles.iter_mut().find(|b| b.id == bot) {
            b.last_thread = Some(new.clone());
        }
        new
    }

    /// Makes a bot a resident of a conversation, or lets it go. Returns whether it is one now.
    pub(super) fn set_resident(&mut self, thread: &str, bot: &str, stay: bool) -> bool {
        let Some(t) = self.state.thread_mut(thread) else { return false };
        t.residents.retain(|b| b != bot);
        if stay {
            t.residents.push(bot.to_string());
        }
        self.watch_at.remove(&(thread.to_string(), bot.to_string()));
        self.dirty = true;
        self.save_soon(true);
        stay
    }

    /// A turn of the conversation `id` has ended: its resident bots listen in.
    pub(super) fn watch_by_residents(&mut self, id: &str, end: End) {
        if end != End::Finished {
            return;
        }
        let Some(t) = self.state.thread(id).filter(|t| !t.busy && !t.connecting && t.bot_id.is_none() && t.remote.is_none() && !t.residents.is_empty()) else { return };
        // the last thing a person wrote, and how many bot messages follow it
        let human = t.items.iter().rev().find_map(|i| match i { Item::User(x) if crate::runtime::attachments::bot_of(x).is_none() => Some(x.clone()), _ => None }).unwrap_or_default();
        let run = t.items.iter().rev().take_while(|i| !matches!(i, Item::User(x) if crate::runtime::attachments::bot_of(x).is_none())).filter(|i| matches!(i, Item::Agent(a) if a.trim_start().starts_with("**"))).count();
        if human.trim().is_empty() || run >= MAX_BOT_RUN {
            return;
        }
        let rows = transcript(t);
        let (project, connection, residents) = (t.project.clone(), t.connection.clone(), t.residents.clone());
        let named = mentioned_bots(&human, &self.state.bot.profiles, None);
        let where_ = project.as_deref().and_then(|p| self.state.project(p)).map(|p| format!(" in the project \"{}\" ({})", p.name, p.path)).unwrap_or_default();
        let project_id = project.as_deref().map(|p| format!(" Its project id is {p}.")).unwrap_or_default();
        for bot in residents {
            // named with an @ in the last message: that is answered already; a bot that is gone is let go
            if named.contains(&bot) || self.state.bot.profiles.iter().all(|b| b.id != bot) {
                continue;
            }
            if self.watch_at.get(&(id.to_string(), bot.clone())).is_some_and(|at| at.elapsed() < COOLDOWN) {
                continue;
            }
            let target = self.bot_thread_for(&bot, project.as_deref(), &connection);
            if target.is_empty() || self.mission_active(&target) {
                continue;
            }
            self.watch_at.insert((id.to_string(), bot.clone()), Instant::now());
            let message = format!("You are a resident of another conversation (id {id}){where_}.{project_id} Nobody mentioned you: you are listening in, and the turn of its assistant has just ended.\n\n\
                The conversation so far:\n{}\n\n\
                Decide whether to speak. Chime in only when you can add something clearly worth the user's attention now: a mistake or risk you see, a better way, a question left unanswered, something missing. \
                If not, reply with exactly: PASS. Do not repeat what was said, do not praise, and do not start work in the project unless it is plainly needed (you can operate this app through your `app` tool: call op \"list\"). \
                What you say last is put into that conversation under your name, so keep it short and written for the user.",
                rows.join("\n\n"));
            if let Some(b) = self.state.thread_mut(&target) {
                b.serves = Some(id.to_string());
                b.rounds = 0;
                b.posted = false;
                b.watching = true;
            }
            self.say_in(&target, message);
        }
    }
}

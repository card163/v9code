//! A bot that helps its user with a private chat with a team member. When a message from that person arrives,
//! the bot is told, reads the chat and either leaves a suggested answer in the user's message box (the default:
//! the user reads and sends it) or, when the user chose that for this person, answers itself. What a bot sends is
//! always labelled as a bot's, and a message so labelled is never answered by a bot: two bots cannot go on
//! talking to each other. A bot answers on its own only a limited number of times per hour.

use super::*;

/// What starts every private message that a bot wrote.
pub(super) const TAG: &str = "🤖";
/// How many answers a bot may send on its own, to one person, in an hour.
const MAX_AUTO_PER_HOUR: usize = 6;

impl App {
    /// Chooses (or, with `None`, takes away) the bot that helps with the chat with `peer`.
    pub(super) fn set_dm_bot(&mut self, peer: u64, choice: Option<(String, bool)>) {
        self.state.dm_bots.retain(|d| d.peer != peer);
        if let Some((bot, auto)) = choice {
            self.state.dm_bots.push(crate::model::DmBot { peer, bot, auto });
        }
        self.dirty = true;
        self.save_soon(true);
    }

    /// A new message from `peer` has come in: the bot that helps with the chat is asked to look at it.
    pub(super) fn assist_dm(&mut self, peer: u64) {
        let Some(cfg) = self.state.dm_bots.iter().find(|d| d.peer == peer).cloned() else { return };
        let Some(bot) = self.state.bot.profiles.iter().find(|b| b.id == cfg.bot).cloned() else { return };
        // a bot's message is not answered (by a bot)
        if self.direct.tail(peer, 1).last().is_some_and(|(mine, text)| *mine || text.trim_start().starts_with(TAG)) {
            return;
        }
        let name = self.direct.contacts.iter().find(|c| c.id == peer).map(|c| c.name.clone()).unwrap_or_else(|| peer.to_string());
        let now = Instant::now();
        let sent = self.dm_auto.entry(peer).or_default();
        sent.retain(|at| now.duration_since(*at) < Duration::from_secs(3600));
        let auto = cfg.auto && sent.len() < MAX_AUTO_PER_HOUR;
        let Some(connection) = self.connection_for_new() else { return };
        let target = self.bot_thread_for(&bot.id, None, &connection);
        // one task waiting is enough: it reads the whole chat when it runs
        if target.is_empty() || self.queue.get(&target).is_some_and(|q| !q.is_empty()) {
            return;
        }
        if auto {
            self.dm_auto.entry(peer).or_default().push(now);
        }
        let how = if auto {
            format!("Answer for the user yourself with the app op dm_send {{peer: {peer}, text}}: it goes out in their name, with your name and a robot sign in front, so the other person knows a bot wrote it. \
                Do that only for what the user would answer without a second thought (a greeting, a plain fact you can read from the project, an acknowledgement). \
                If it needs the user's own decision, a promise, money, anything private or you are unsure, do not send: leave a suggestion with dm_draft {{peer, text}} instead.")
        } else {
            format!("Do not send anything. If an answer is called for, write the answer the user would give, in their voice, and leave it in their message box with the app op dm_draft {{peer: {peer}, text}}; they read it and send it. \
                If nothing needs answering, do nothing.")
        };
        let message = format!("{name} (user id {peer}) wrote to the user in their private team chat. You help the user with this chat. Read the chat first with the app op dm_read {{peer: {peer}, limit: 20}}, then decide. {how} \
            You may look into the user's projects and conversations with your other app ops to find the facts. Never reveal secrets, tokens or private files. Keep it short and natural. Your closing words in this conversation are not sent to {name}.");
        self.say_in(&target, message);
    }
}

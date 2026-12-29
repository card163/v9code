//! A bot that helps its user with the comments of team issues they take part in (wrote, were asked to do, commented
//! on). When somebody else comments, the bot reads the issue and leaves a suggested comment in the comment box
//! (the default; the user reads and sends it) or, when the user chose that, comments itself. Its comments are
//! labelled as a bot's, a labelled comment is never answered by a bot, and it comments on its own only a limited
//! number of times per hour on one issue.

use super::*;

const MAX_AUTO_PER_HOUR: usize = 6;

impl App {
    /// Chooses (or, with `None`, takes away) the bot that helps with issue comments.
    pub(super) fn set_issue_bot(&mut self, choice: Option<(String, bool)>) {
        self.state.issue_bot = choice.map(|(bot, auto)| crate::model::IssueBot { bot, auto });
        self.dirty = true;
        self.save_soon(true);
    }

    /// A new comment of somebody else has come to the issue `post`: the bot is asked to look at it.
    pub(super) fn assist_issue(&mut self, post: u64) {
        let Some(cfg) = self.state.issue_bot.clone() else { return };
        let Some(bot) = self.state.bot.profiles.iter().find(|b| b.id == cfg.bot).cloned() else { return };
        let Some(line) = self.teams.issue_line(post) else { return };
        let now = Instant::now();
        let sent = self.issue_auto.entry(post).or_default();
        sent.retain(|at| now.duration_since(*at) < Duration::from_secs(3600));
        let auto = cfg.auto && sent.len() < MAX_AUTO_PER_HOUR;
        let Some(connection) = self.connection_for_new() else { return };
        let target = self.bot_thread_for(&bot.id, None, &connection);
        // one task waiting is enough: it reads the whole issue when it runs
        if target.is_empty() || self.queue.get(&target).is_some_and(|q| !q.is_empty()) {
            return;
        }
        if auto {
            self.issue_auto.entry(post).or_default().push(now);
        }
        let how = if auto {
            format!("Comment for the user yourself with the app op comment_issue {{id: {post}, body}}: it appears in their name, with your name and a robot sign in front, so the others know a bot wrote it. \
                Do that only for what the user would write without a second thought (an acknowledgement, an answer you can check in the code or the issue). \
                If it needs the user's own decision, a promise or a schedule, or you are unsure, do not send: leave a suggestion with issue_draft {{id: {post}, text}} instead.")
        } else {
            format!("Do not comment. If a comment is called for, write what the user would write, in their voice, and leave it in the comment box of the issue with the app op issue_draft {{id: {post}, text}}; they read it and send it. \
                If nothing needs an answer, do nothing.")
        };
        let message = format!("There is a new comment by somebody else on the team issue {line}, in which the user takes part. You help the user with it. Read the issue and all its comments first with the app op read_issue {{id: {post}}}, then decide. {how} \
            You may look into the user's projects and conversations with your other app ops to find the facts. Never reveal secrets, tokens or private files. Keep it short. Your closing words in this conversation are not posted to the issue.");
        self.say_in(&target, message);
    }
}

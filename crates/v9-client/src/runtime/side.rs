//! Side sessions of an agent, kept out of the conversation: titles and next-message guesses, and code completion.

use super::*;

/// What to ask the agent for: a title for the whole conversation and the user's likely next message.
pub(super) fn assist_prompt(user: &str, agent: &str, want_title: bool) -> String {
    let cut = |s: &str, n: usize| -> String {
        let t: String = s.chars().take(n).collect();
        if s.chars().count() > n { format!("{t}…") } else { t }
    };
    let title = if want_title {
        "TITLE: a short title for this conversation, at most 20 characters (or 6 words), no quotes, no trailing punctuation\n"
    } else {
        ""
    };
    format!(
        "You help a chat client. Do not use any tools and do not touch any files. Read the exchange below and reply with exactly these lines, nothing else:\n{title}NEXT: the single most likely next message the user would send, written in the user's own voice, one short sentence (under 60 characters). If no follow-up is natural, write NEXT: -\nWrite in the same language as the user's message.\n\n[User]\n{}\n\n[Assistant]\n{}",
        cut(user, 600),
        cut(agent, 1500)
    )
}

/// Pulls the `TITLE:` and `NEXT:` lines out of the agent's answer.
pub(super) fn parse_assist(reply: &str) -> (Option<String>, Option<String>) {
    let (mut title, mut next) = (None, None);
    let clean = |v: &str| -> Option<String> {
        let v = v.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」' | '`' | '*')).trim();
        (!v.is_empty() && v != "-" && v != "—").then(|| v.to_string())
    };
    for line in reply.lines() {
        let line = line.trim().trim_start_matches(['*', '#', ' ']);
        for (key, slot) in [("TITLE", &mut title), ("NEXT", &mut next)] {
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(v) = rest.trim_start_matches(['*']).strip_prefix([':', '：']) {
                    if slot.is_none() {
                        *slot = clean(v.trim_start_matches(['*']));
                    }
                }
            }
        }
    }
    (title, next)
}

/// Asks one question in the side session (made on first use) and returns its whole answer.
pub(super) async fn side_ask(client: &AcpClient, cwd: &str, side: &tokio::sync::Mutex<Option<String>>, text: &std::sync::Mutex<HashMap<String, String>>, prompt: &str) -> Option<String> {
    // one question at a time, so the answers do not mix
    let mut slot = side.lock().await;
    if slot.is_none() {
        let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.ok()?;
        *slot = Some(s["sessionId"].as_str()?.to_string());
    }
    let id = slot.clone()?;
    text.lock().unwrap().remove(&id);
    client.request("session/prompt", acp::prompt_params(&id, prompt)).await.ok()?;
    // the last chunks may still be on their way to the loop that collects them
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    text.lock().unwrap().remove(&id)
}

/// The side session code completion uses (apart from the one for titles, so the two never wait
/// for each other), and which ask is the newest.
#[derive(Default)]
pub(super) struct CompSide {
    /// The session id and how many asks it has answered; it is replaced now and then so its
    /// history stays short.
    pub(super) slot: tokio::sync::Mutex<(Option<String>, u32)>,
    /// The session id, readable without waiting for an ask that is running.
    pub(super) current: std::sync::Mutex<Option<String>>,
    pub(super) latest: std::sync::atomic::AtomicU64,
}

const COMP_SESSION_ASKS: u32 = 12;

/// `None` when the ask went stale, or the agent failed.
pub(super) async fn comp_ask(client: &AcpClient, cwd: &str, comp: &CompSide, text: &std::sync::Mutex<HashMap<String, String>>, id: u64, prompt: &str) -> Option<String> {
    use std::sync::atomic::Ordering;
    let mut slot = comp.slot.lock().await;
    if comp.latest.load(Ordering::SeqCst) != id {
        return None;
    }
    if slot.0.is_none() || slot.1 >= COMP_SESSION_ASKS {
        let s = client.request("session/new", acp::new_session_params(cwd, vec![])).await.ok()?;
        *slot = (Some(s["sessionId"].as_str()?.to_string()), 0);
        *comp.current.lock().unwrap() = slot.0.clone();
    }
    let sid = slot.0.clone()?;
    slot.1 += 1;
    text.lock().unwrap().remove(&sid);
    let stop = client.request("session/prompt", acp::prompt_params(&sid, prompt)).await.ok().and_then(|r| r["stopReason"].as_str().map(str::to_string));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let reply = text.lock().unwrap().remove(&sid);
    if stop.as_deref() == Some("cancelled") || comp.latest.load(Ordering::SeqCst) != id {
        return None;
    }
    reply
}

/// What to ask for: the code that goes at the caret, and nothing else.
pub(super) fn completion_prompt(name: &str, lang: &str, prefix: &str, suffix: &str) -> String {
    format!(
        "You are a code completion engine inside an editor. Do not use any tools and do not touch any files. \
Continue the {lang} file `{name}` at the marker <CURSOR>. Reply with ONLY the text to insert at the marker: no explanation, no markdown fences, \
do not repeat code that is already there, match the indentation and style, at most 8 lines. If nothing sensible follows, reply with nothing.\n\n{prefix}<CURSOR>{suffix}"
    )
}

/// Takes the code out of the agent's answer: no fences, no echo of the text before the caret,
/// at most eight lines.
pub(super) fn clean_completion(reply: &str, prefix: &str) -> String {
    let mut t = reply.trim_matches('\n').to_string();
    if t.trim_start().starts_with("```") {
        let body = t.trim_start().trim_start_matches('`');
        let body = body.split_once('\n').map_or("", |(_, rest)| rest);
        t = body.split("```").next().unwrap_or("").trim_matches('\n').to_string();
    }
    t = t.replace("<CURSOR>", "");
    // the agent sometimes starts again from the line the caret is on
    let line_start = prefix.rsplit('\n').next().unwrap_or("");
    if !line_start.trim().is_empty() {
        if let Some(rest) = t.strip_prefix(line_start) {
            t = rest.to_string();
        }
    }
    let lines: Vec<&str> = t.lines().take(8).collect();
    lines.join("\n").trim_end().to_string()
}

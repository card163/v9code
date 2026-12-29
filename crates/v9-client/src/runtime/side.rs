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
    // no answer yet (the title is asked for when the message goes out): the title alone, from the user's words
    if agent.is_empty() && want_title {
        return format!(
            "You help a chat client. Do not use any tools and do not touch any files. Read the user's first message below and reply with exactly one line, nothing else:\n{title}Write in the same language as the user's message.\n\n[User]\n{}",
            cut(user, 600)
        );
    }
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
        let sid = s["sessionId"].as_str()?.to_string();
        // a title needs no big model: switch this session to the agent's light one (best effort)
        if let Some(model) = acp::parse_choices(&s).model {
            if let Some(light) = light_model(&model) {
                if light != model.current {
                    let (method, params) = acp::set_choice_request(&sid, acp::ChoiceKind::Model, &model.via, light);
                    let _ = client.request(method, params).await;
                }
            }
        }
        *slot = Some(sid);
    }
    let id = slot.clone()?;
    text.lock().unwrap().remove(&id);
    client.request("session/prompt", acp::prompt_params(&id, prompt)).await.ok()?;
    // the last chunks may still be on their way to the loop that collects them
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    text.lock().unwrap().remove(&id)
}

/// How costly a model is, by the tier word in its id or name (lower is cheaper). The protocol carries no
/// prices, so the family names stand in for them; a model with no known word sits in the middle, and one
/// that draws on paid usage credits is put behind every other.
fn model_cost(o: &acp::ChoiceOption) -> u32 {
    let text = format!("{} {}", o.value, o.name).to_lowercase();
    // whole words only: "gemini" is not "mini"
    let words: Vec<&str> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let tier = |w: &str| match w {
        "nano" => Some(0),
        "haiku" | "luna" | "lite" | "flash" | "mini" | "spark" => Some(1),
        "small" | "fast" | "turbo" => Some(2),
        "sonnet" | "codex" => Some(5),
        "pro" | "plus" | "large" => Some(7),
        "opus" | "max" | "ultra" => Some(9),
        _ => None,
    };
    let base = words.iter().filter_map(|w| tier(w)).min().unwrap_or(5);
    base + if o.credits { 20 } else { 0 }
}

/// The cheapest model an agent offers, for side questions such as a title (Claude's Haiku, ChatGPT's Luna and
/// so on). `None` when none is cheaper than the one the session already has.
pub(super) fn light_model(choice: &acp::Choice) -> Option<&str> {
    let best = choice.options.iter().min_by_key(|o| model_cost(o))?;
    let current = choice.options.iter().find(|o| o.value == choice.current).map_or(5, model_cost);
    (model_cost(best) < current).then_some(best.value.as_str())
}

#[cfg(test)]
mod light_model_tests {
    use super::*;

    fn choice(values: &[(&str, &str)]) -> acp::Choice {
        acp::parse_choices(&serde_json::json!({"models": {
            "currentModelId": values[0].0,
            "availableModels": values.iter().map(|(id, name)| serde_json::json!({"modelId": id, "name": name})).collect::<Vec<_>>()
        }})).model.unwrap()
    }

    #[test]
    fn a_title_before_the_answer_asks_for_the_title_alone() {
        let p = assist_prompt("fix the login bug", "", true);
        assert!(p.contains("TITLE:") && !p.contains("NEXT:") && !p.contains("[Assistant]"));
        // after the answer both are asked for, as before
        let p = assist_prompt("fix the login bug", "done", false);
        assert!(p.contains("NEXT:") && p.contains("[Assistant]"));
    }

    #[test]
    fn picks_the_cheapest_model_the_agent_offers() {
        // Claude: Haiku over Sonnet and Opus
        assert_eq!(light_model(&choice(&[("opus", "Opus"), ("sonnet", "Sonnet"), ("claude-haiku-5-5", "Haiku 5.5")])), Some("claude-haiku-5-5"));
        // ChatGPT: Luna; and mini beats the full model, nano beats mini
        assert_eq!(light_model(&choice(&[("gpt-big", "GPT Big"), ("gpt-luna", "Luna")])), Some("gpt-luna"));
        assert_eq!(light_model(&choice(&[("gpt-5", "GPT-5"), ("gpt-5-mini", "GPT-5 mini"), ("gpt-5-nano", "GPT-5 nano")])), Some("gpt-5-nano"));
        // another vendor's names work too, and "gemini" is not "mini"
        assert_eq!(light_model(&choice(&[("gemini-pro", "Gemini Pro"), ("gemini-flash", "Gemini Flash")])), Some("gemini-flash"));
        assert_eq!(light_model(&choice(&[("gemini", "Gemini"), ("gemini-pro", "Gemini Pro")])), None);
    }

    #[test]
    fn keeps_the_model_when_nothing_is_cheaper_or_nothing_is_known() {
        // already on the cheapest one
        assert_eq!(light_model(&choice(&[("haiku", "Haiku"), ("opus", "Opus")])), None);
        // names that say nothing about cost
        assert_eq!(light_model(&choice(&[("a", "Alpha"), ("b", "Beta")])), None);
        // a single model
        assert_eq!(light_model(&choice(&[("only", "Only")])), None);
    }

    #[test]
    fn a_model_that_draws_on_paid_credits_is_not_picked_for_a_title() {
        let c = acp::parse_choices(&serde_json::json!({"models": {
            "currentModelId": "big",
            "availableModels": [
                {"modelId": "big", "name": "Big"},
                {"modelId": "cheap-mini", "name": "Mini", "_meta": {"requiresUsageCredits": true}},
                {"modelId": "mid-small", "name": "Small"}
            ]
        }})).model.unwrap();
        assert_eq!(light_model(&c), Some("mid-small"));
    }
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

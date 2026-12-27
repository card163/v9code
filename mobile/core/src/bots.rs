//! The bots of the computer in what the phone shows: what a bot said gets its name and face, the bots of the
//! conversation on screen are listed for the strip at the top, and the threads of a bot say whose they are.
//! The screens only draw what is here; the same rules as the computer's own window.

use serde_json::{json, Value as V};

/// A message the bot wrote into the conversation starts with a line holding its name between two \u{1}.
pub fn split_bot(text: &str) -> Option<(&str, &str)> {
    let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
    let name = line.strip_prefix("\u{1}bot:")?.strip_suffix('\u{1}')?;
    Some((name, rest))
}

/// "**Name**" opening a text, then a line break: the name and what follows.
fn bold_name(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.trim_start().strip_prefix("**")?.split_once("**")?;
    let name = name.trim();
    (!name.is_empty() && !name.contains('\n') && rest.starts_with(['\n', ' '])).then(|| (name, rest.trim_start()))
}

fn rows(v: &V) -> impl Iterator<Item = &V> {
    v.as_array().into_iter().flatten()
}

/// Names a bot by what follows an @: its name without spaces.
fn mention(name: &str) -> String {
    name.split_whitespace().collect()
}

fn mentions(text: &str, token: &str) -> bool {
    !token.is_empty()
        && text.split_whitespace().any(|w| {
            w.strip_prefix('@').is_some_and(|w| w.trim_end_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case(token))
        })
}

/// Brings `view` up to date: rows of bots get `bot` and `avatar`, `participants` lists the bots in the
/// conversation, and each thread of a bot gets `botName` and `botAvatar`. Safe to run again on its own output.
pub fn decorate(view: &mut V) {
    // what follows an @ to name each bot (the computer's rule: its name without spaces); the bot a conversation
    // belongs to is not offered in it
    if let Some(list) = view.get_mut("bots").and_then(V::as_array_mut) {
        for b in list {
            b["mention"] = json!(mention(b["name"].as_str().unwrap_or("")));
        }
    }
    let bots: Vec<V> = rows(&view["bots"]).cloned().collect();
    let own_bot = rows(&view["threads"]).find(|t| t["id"] == view["thread"]).map(|t| t["bot"].clone()).filter(|b| !b.is_null());
    view["mentionable"] = json!(bots.iter().filter(|b| !b["mention"].as_str().unwrap_or("").is_empty() && own_bot.as_ref().is_none_or(|o| *o != b["id"])).collect::<Vec<_>>());
    let face = |name: &str| bots.iter().find(|b| b["name"] == name).map(|b| b["avatar"].as_i64().unwrap_or(0)).unwrap_or(-1);
    // whose conversation each thread is
    // (`get_mut`, never `view[..]` on the left: indexing a missing key for writing puts a null there, and the
    // phone's poll takes the items out of the view while it runs, then puts them back only if the key is missing)
    if let Some(list) = view.get_mut("threads").and_then(V::as_array_mut) {
        for t in list {
            let owner = bots.iter().find(|b| !t["bot"].is_null() && b["id"] == t["bot"]);
            t["botName"] = owner.map_or(V::Null, |b| b["name"].clone());
            t["botAvatar"] = owner.map_or(V::Null, |b| b["avatar"].clone());
        }
    }
    let have_items = view.get("items").is_some_and(V::is_array);
    let owner = rows(&view["threads"]).find(|t| t["id"] == view["thread"]).and_then(|t| t["botName"].as_str().map(str::to_string));
    let mut speakers: Vec<String> = owner.iter().cloned().collect();
    let mut said = |name: &str, speakers: &mut Vec<String>| {
        if bots.iter().any(|b| b["name"] == name) && !speakers.iter().any(|n| n == name) {
            speakers.push(name.to_string());
        }
    };
    if let Some(items) = view.get_mut("items").and_then(V::as_array_mut) {
        for row in items.iter_mut() {
            match row["role"].as_str().unwrap_or("") {
                "Bot" => {
                    let name = row["bot"].as_str().unwrap_or("").to_string();
                    row["avatar"] = json!(face(&name));
                    said(&name, &mut speakers);
                }
                "Agent" => {
                    let text = row["text"].as_str().unwrap_or("").to_string();
                    // put in by a bot, with its name in bold in front (once or more)
                    let mut body = text.as_str();
                    let mut by: Option<&str> = None;
                    while let Some((name, rest)) = bold_name(body) {
                        if bots.iter().any(|b| b["name"] == name) && by.is_none_or(|b| b == name) {
                            by = Some(name);
                            body = rest;
                        } else {
                            break;
                        }
                    }
                    if let Some(name) = by {
                        let (name, body) = (name.to_string(), body.to_string());
                        row["blocks"] = crate::markdown::blocks(&body);
                        row["files"] = crate::markdown::files(&body);
                        row["text"] = json!(body);
                        row["bot"] = json!(name);
                    } else if let Some(o) = &owner {
                        row["bot"] = json!(o);
                    }
                    if let Some(name) = row["bot"].as_str().map(str::to_string) {
                        row["avatar"] = json!(face(&name));
                        said(&name, &mut speakers);
                    }
                }
                "User" => {
                    let text = row["text"].as_str().unwrap_or("").to_string();
                    for b in &bots {
                        if mentions(&text, &mention(b["name"].as_str().unwrap_or(""))) {
                            said(b["name"].as_str().unwrap_or(""), &mut speakers);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if !have_items {
        return;
    }
    // working here means working in this conversation, which the computer says per thread
    let working: Vec<V> = rows(&view["threads"]).find(|t| t["id"] == view["thread"]).map(|t| rows(&t["working_bots"]).cloned().collect()).unwrap_or_default();
    view["participants"] = json!(bots.iter().filter(|b| speakers.iter().any(|n| b["name"] == n.as_str()))
        .map(|b| { let mut b = b.clone(); b["working"] = json!(working.contains(&b["id"])); b }).collect::<Vec<_>>());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> V {
        json!({
            "thread": "t1",
            "bots": [{"id": "b1", "name": "Code Helper", "avatar": 4, "working": true, "thread": "tb"}, {"id": "b2", "name": "Idle", "avatar": 7, "working": false, "thread": null}],
            "threads": [{"id": "t1", "bot": null, "working_bots": ["b1"]}, {"id": "tb", "bot": "b1"}],
            "items": [
                {"role": "User", "text": "@CodeHelper, pull main"},
                {"role": "Bot", "bot": "Code Helper", "text": "git pull"},
                {"role": "Agent", "text": "**Idle**\n\n**Idle**\n\nAll good", "blocks": [], "files": []},
                {"role": "Agent", "text": "plain reply"},
            ]
        })
    }

    #[test]
    fn the_bots_that_can_be_named_with_an_at() {
        let mut v = view();
        v["bots"][0]["name"] = json!("Code  Helper");
        decorate(&mut v);
        assert_eq!(v["bots"][0]["mention"], "CodeHelper", "its name without spaces, as on the computer");
        // in an ordinary conversation every bot can be named
        assert_eq!(v["mentionable"].as_array().unwrap().len(), 2);
        // in a bot's own conversation, not that bot
        v["thread"] = json!("tb");
        decorate(&mut v);
        let names: Vec<&str> = v["mentionable"].as_array().unwrap().iter().map(|b| b["mention"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["Idle"]);
        // a bot with no name cannot be named
        v["bots"] = json!([{"id": "x", "name": "  ", "avatar": 0}]);
        decorate(&mut v);
        assert!(v["mentionable"].as_array().unwrap().is_empty());
    }

    #[test]
    fn marker_and_names() {
        assert_eq!(split_bot("\u{1}bot:Code Helper\u{1}\ngit pull"), Some(("Code Helper", "git pull")));
        assert_eq!(split_bot("hello"), None);
        assert_eq!(bold_name("**Idle**\n\nhi"), Some(("Idle", "hi")));
        assert_eq!(bold_name("**bold** text"), Some(("bold", "text")));
        assert_eq!(bold_name("plain"), None);
    }

    #[test]
    fn rows_get_faces_and_the_strip_lists_the_bots() {
        let mut v = view();
        decorate(&mut v);
        let items = v["items"].as_array().unwrap();
        assert_eq!(items[1]["avatar"], 4);
        assert_eq!(items[2]["bot"], "Idle");
        assert_eq!(items[2]["avatar"], 7);
        assert_eq!(items[2]["text"], "All good", "the name is not said twice");
        assert!(items[3]["bot"].is_null(), "an ordinary reply stays the agent's");
        let who: Vec<&str> = v["participants"].as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap()).collect();
        assert_eq!(who, vec!["Code Helper", "Idle"]);
        assert_eq!(v["participants"][0]["working"], true);
        assert_eq!(v["participants"][1]["working"], false, "only the bots the computer says work in this conversation");
        // again on its own output changes nothing
        let once = v.clone();
        decorate(&mut v);
        assert_eq!(v, once);
    }

    #[test]
    fn without_the_items_nothing_is_written_into_them() {
        // the poll takes the items out while it runs: they must not come back as a null
        let mut v = view();
        v.as_object_mut().unwrap().remove("items");
        v["participants"] = json!([{"name": "kept"}]);
        decorate(&mut v);
        assert!(v.get("items").is_none());
        assert_eq!(v["participants"], json!([{"name": "kept"}]));
        assert_eq!(v["threads"][1]["botName"], "Code Helper");
    }

    #[test]
    fn a_bots_own_conversation_speaks_with_its_face() {
        let mut v = view();
        v["thread"] = json!("tb");
        v["items"] = json!([{"role": "Agent", "text": "done"}]);
        decorate(&mut v);
        assert_eq!(v["items"][0]["bot"], "Code Helper");
        assert_eq!(v["items"][0]["avatar"], 4);
        assert_eq!(v["threads"][1]["botName"], "Code Helper");
        assert_eq!(v["participants"].as_array().unwrap().len(), 1);
        // a bot that is gone has no face but keeps its name
        v["bots"] = json!([]);
        v["items"] = json!([{"role": "Bot", "bot": "Gone", "text": "x"}]);
        decorate(&mut v);
        assert_eq!(v["items"][0]["avatar"], -1);
    }
}

#[cfg(test)]
mod loading_tests {
    use super::*;

    #[test]
    fn a_conversation_that_has_not_come_yet_is_loading_and_has_no_bots() {
        // before the first items the strip has nothing to list, and what is shown must say it is loading
        let mut v = json!({"thread": "t1", "loading": true, "items": [], "bots": [{"id": "b1", "name": "Code Helper", "avatar": 1, "working": false}], "threads": [{"id": "t1"}]});
        decorate(&mut v);
        assert_eq!(v["participants"], json!([]));
        assert_eq!(v["loading"], true);
    }
}

#[cfg(test)]
mod real_data {
    use super::*;

    /// `V9_STATE=~/.v9/state.json cargo test --lib real_conversation -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_conversation() {
        let path = std::env::var("V9_STATE").unwrap();
        let state: V = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let bots: Vec<V> = rows(&state["bot"]["profiles"]).map(|b| json!({"id": b["id"], "name": b["name"].as_str().unwrap_or("").trim(), "avatar": b["avatar"], "working": false})).collect();
        for t in rows(&state["threads"]).filter(|t| t["items"].as_array().is_some_and(|i| i.len() > 20)).take(6) {
            let mut history = crate::History::default();
            let mut items = t["items"].clone();
            let out = history.update(0, &mut items).unwrap();
            let mut view = json!({"thread": t["id"], "bots": bots, "threads": [{"id": t["id"], "bot": t["bot_id"], "working_bots": []}], "items": out});
            let before = serde_json::to_string(&view["items"]).unwrap().len();
            decorate(&mut view);
            let after = serde_json::to_string(&view["items"]).unwrap().len();
            let n = view["items"].as_array().unwrap().len();
            let participants = view["participants"].as_array().unwrap().len();
            println!("{:?}: {} rows, {} -> {} bytes, {} participants", t["title"], n, before, after, participants);
        }
    }
}

#[cfg(test)]
mod open_bot_tests {
    use super::*;

    #[test]
    fn a_bot_is_opened_only_when_the_computer_can_and_it_exists() {
        let mut app = crate::App::default();
        app.view["bots"] = json!([{"id": "b1", "name": "Code Helper", "avatar": 1, "working": false, "thread": null}]);
        // an older computer does not know bots
        app.view["hostVersion"] = json!(12);
        assert!(app.act(json!({"op": "open_bot", "id": "b1"})).unwrap_err().contains("升级"));
        app.view["hostVersion"] = json!(13);
        assert!(app.act(json!({"op": "open_bot", "id": "gone"})).unwrap_err().contains("不存在"));
        // known, with no conversation yet: it has to ask the computer, which needs the link
        assert!(app.act(json!({"op": "open_bot", "id": "b1"})).unwrap_err().contains("连接"));
        assert!(app.view["awaitBot"].is_null());
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn a_plain_note_of_the_computer_is_not_shown_as_a_problem() {
        let mut history = crate::History::default();
        let mut items = json!([{"Notice": "ℹ Passed to Code Helper."}, {"Notice": "Stopped."}]);
        let rows = history.update(0, &mut items).unwrap();
        assert_eq!(rows[0]["text"], "Passed to Code Helper.");
        assert_eq!(rows[0]["note"], true);
        assert!(rows[1]["note"].is_null(), "a problem stays one");
    }
}

//! The app as a tool of the agent (`v9/app`, reached through the proxy's `app` tool): a table of
//! named operations, each with a risk level, that the window carries out for an agent. Adding a
//! capability for agents means adding one row to [`OPS`] and one arm to the window's
//! `run_agent_op`; the agent finds it through `op: "list"`, so the proxy needs no change.
//! Off unless the user turns it on in Settings.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use v9_core::rpc::RpcError;

use crate::model::Event;
use crate::runtime::Emit;

/// Bumped when an operation changes its meaning; `list` reports it.
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Risk {
    /// Only looks.
    Read,
    /// Moves around the window; nothing is changed or sent.
    Ui,
    /// Starts work: another agent turn runs, and takes quota.
    Act,
}

pub struct Op {
    pub name: &'static str,
    pub about: &'static str,
    pub args: &'static str,
    pub risk: Risk,
}

pub const OPS: [Op; 60] = [
    Op { name: "list", about: "The operations this app offers an agent", args: "{}", risk: Risk::Read },
    Op { name: "read_quota", about: "Read account quota windows shown in Settings for all agent connections; used is a fraction, resets_at is Unix seconds; source distinguishes snapshot, last_reported and unavailable", args: "{}", risk: Risk::Read },
    Op { name: "state", about: "The thread on screen, the open panes, the project folder, the threads and the open files", args: "{}", risk: Risk::Read },
    Op { name: "open_pane", about: "Show a side pane and bring it to the front", args: "{pane: changes | terminal | browser | simulator}", risk: Risk::Ui },
    Op { name: "close_pane", about: "Close a side pane", args: "{pane: changes | terminal | browser | simulator}", risk: Risk::Ui },
    Op { name: "select_thread", about: "Show another thread (conversation)", args: "{id}", risk: Risk::Ui },
    Op { name: "open_file", about: "Open a file of the project in the code editor", args: "{path: absolute or relative to the project folder}", risk: Risk::Ui },
    Op { name: "prefill_prompt", about: "Put text into the message box without sending it; the user decides whether to send", args: "{text, append?: bool}", risk: Risk::Ui },
    Op { name: "spawn_thread", about: "Open a sub-thread for part of a big task: a new thread in the same project, listed under this one, that works on the prompt by itself. Returns its id at once; open several to work in parallel, then read each with thread_status. A sub-thread cannot open sub-threads, and at most 5 can run at a time", args: "{prompt: what the sub-thread must do, with all the context it needs (it does not see this conversation), title?: short name, agent?: the name of another agent (see \"agents\" in op state) to run it on; default: the same agent as this thread}", risk: Risk::Act },
    Op { name: "transcribe_audio", about: "Turn a local audio file (m4a, mp3, wav, ogg, flac; at most 20 MB) into text with the app's offline speech recognition. Nothing leaves the computer. Voice messages from the phone are saved under ~/.v9/voice-messages/. Can take a while for long audio", args: "{path: absolute path of the audio file}", risk: Risk::Read },
    Op { name: "list_projects", about: "The projects of this app: id, name and folder", args: "{}", risk: Risk::Read },
    Op { name: "list_threads", about: "The conversations, newest first. For each: id, title, what it started with, the last message, whether it is busy answering. Give a project (id or name) to see only that project's: pick the one whose topic fits your task", args: "{project?: project id or name, limit?: at most 100}", risk: Risk::Read },
    Op { name: "read_thread", about: "The latest messages of a conversation (yours or a project's), oldest first", args: "{id, limit?: how many messages, default 20, at most 100}", risk: Risk::Read },
    Op { name: "send_message", about: "Say something in another conversation, e.g. a project's: sends the text there as if the user typed it, and the agent of that conversation (which works in the project's folder) acts on it. With \"project\" (id or name) and no \"id\", a project that has conversations answers with the list so that you choose the best fit; one without any gets a new conversation. Cannot be used on the conversation you are in. The agent needs time: poll read_thread until busy is false, then read its answer", args: "{text: the prompt, with all the context needed, id?: conversation id, project?: project id or name, new?: true to open a new conversation in the project, agent?: connection name for a new one}", risk: Risk::Act },
    Op { name: "team_overview", about: "The user's teams, their projects and the latest issues (id, title, author, number of comments)", args: "{}", risk: Risk::Read },
    Op { name: "read_issue", about: "One team issue with its text and all its comments", args: "{id: issue id}", risk: Risk::Read },
    Op { name: "comment_issue", about: "Write a comment on a team issue, in the name of the signed-in user; the team members see it. A bot's comment is marked with its name and a robot sign", args: "{id: issue id, body: the comment (markdown)}", risk: Risk::Act },
    Op { name: "issue_draft", about: "Leave a suggested comment in the comment box of a team issue, without sending it: the user reads it and decides. Prefer this to comment_issue unless the user told you to comment for them", args: "{id: issue id, text: markdown}", risk: Risk::Ui },
    Op { name: "find_person", about: "Find a person of the user's teams and private chats by name, remark or alias, however it is written (\"Z.pefei\" finds pefei). Use it before dm_send / dm_draft when the user names someone. Several equal matches or none: ask the user who is meant. Outside address books (DingTalk) are not searched", args: "{query}", risk: Risk::Read },
    Op { name: "set_person_note", about: "Remember what the user calls a person: a remark and/or other names, so that find_person finds them next time. Do it when the user tells you who a name is", args: "{user: id from find_person, remark?, aliases?: [names] (replaces the list)}", risk: Risk::Ui },
    Op { name: "dm_contacts", about: "The team members one can write to privately, with unread counts", args: "{}", risk: Risk::Read },
    Op { name: "dm_read", about: "The latest private messages with a team member", args: "{peer: user id, limit?: default 20, at most 100}", risk: Risk::Read },
    Op { name: "dm_send", about: "Send a private message to a team member, in the name of the signed-in user (end-to-end, device to device; kept here until the direct link is up). A bot's message is marked with its name and a robot sign", args: "{peer: user id, text}", risk: Risk::Act },
    Op { name: "dm_draft", about: "Leave a suggested private message in the user's message box for a team member, without sending it: the user reads it and decides. Prefer this to dm_send unless the user told you to answer for them", args: "{peer: user id, text}", risk: Risk::Ui },
    Op { name: "post_reply", about: "Put your answer into a conversation as a message from you, e.g. the one where the user mentioned you with an @ (its id is in the message you got). It is shown under your name; the agent of that conversation is not started", args: "{id: conversation id, text}", risk: Risk::Act },
    Op { name: "assignments", about: "The matters handed to people from DingTalk group chats (kept in this client's database). Open ones by default", args: "{chat_id?: only this chat, all?: true to include done and cancelled}", risk: Risk::Read },
    Op { name: "assign", about: "Record that you handed a matter from a DingTalk group to someone, so that it is followed up and not lost. The group stays followed until it is closed", args: "{chat_id, chat_title?, assignee: name from the roster, reporter?: who raised it, summary: the matter and what is expected}", risk: Risk::Ui },
    Op { name: "assignment_update", about: "Change a recorded matter: when the handler reports back mark it done, or cancelled; add a note", args: "{id, status?: open|done|cancelled, note?}", risk: Risk::Ui },
    Op { name: "ask_user", about: "Hand a decision to the user: puts your question into their conversation (the one this task came from, or \"id\"), tells them, and waits for them. Use it when you cannot decide the next step yourself, or need their permission or choice", args: "{text: what you need from them, with the options you see, id?: conversation id}", risk: Risk::Act },
    Op { name: "thread_status", about: "How a sub-thread you opened is doing: busy while it works, then its reply. Poll until busy is false", args: "{id}", risk: Risk::Read },
    Op { name: "stop_thread", about: "Stop what a conversation's agent is doing now", args: "{id}", risk: Risk::Act },
    Op { name: "rename_thread", about: "Give a conversation a new title", args: "{id, title}", risk: Risk::Ui },
    Op { name: "delete_thread", about: "Delete a conversation and its sub-threads for good. Ask the user first, then pass confirm", args: "{id, confirm: true}", risk: Risk::Act },
    Op { name: "compact_thread", about: "Shrink the context of an idle conversation (its agent's /compact, or a summary)", args: "{id}", risk: Risk::Act },
    Op { name: "switch_agent", about: "Continue an idle conversation with another configured agent (see \"agents\" in op state)", args: "{id, agent: connection name}", risk: Risk::Act },
    Op { name: "add_project", about: "Add a project: a folder (absolute path) of the machine the agents run on, with optional further folders", args: "{path, name?, extra?: [paths]}", risk: Risk::Ui },
    Op { name: "update_project", about: "Change a project's name, folders or pin", args: "{id: project id or name, name?, path?, extra?: [paths], pinned?: bool}", risk: Risk::Ui },
    Op { name: "remove_project", about: "Take a project out of the app (the folder stays; its conversations lose the project). Ask the user first, then pass confirm", args: "{id: project id or name, confirm: true}", risk: Risk::Act },
    Op { name: "list_bots", about: "The bots of this client: id, name, @mention, role instructions, agent, model, avatar", args: "{}", risk: Risk::Read },
    Op { name: "create_bot", about: "Create a bot that can be @-mentioned in conversations", args: "{name, instructions: its role, agent?: connection name, model?, avatar?: 0..19}", risk: Risk::Act },
    Op { name: "update_bot", about: "Change a bot: only the given fields", args: "{id: bot id, name or @mention, name?, instructions?, agent?, model?, avatar?}", risk: Risk::Act },
    Op { name: "delete_bot", about: "Delete a bot (its conversations stay as plain ones). Ask the user first, then pass confirm", args: "{id: bot id, name or @mention, confirm: true}", risk: Risk::Act },
    Op { name: "join_thread", about: "Make a bot a resident of a conversation: after each turn of it the bot reads what was said and may chime in without an @ (or says nothing). Costs a turn of the bot each time, so use it when the user wants a bot to keep watch", args: "{id: conversation id (default: the one your task is for), bot?: bot id, name or @mention (default: you)}", risk: Risk::Act },
    Op { name: "leave_thread", about: "Stop a bot staying in a conversation", args: "{id?, bot?}", risk: Risk::Act },
    Op { name: "terminal_list", about: "The shells of the terminal panel of a conversation (the one you are in by default)", args: "{id?: conversation id}", risk: Risk::Read },
    Op { name: "terminal_open", about: "Open one more shell in the terminal panel; it shows up in terminal_list a moment later", args: "{id?}", risk: Risk::Act },
    Op { name: "terminal_send", about: "Type into a shell of the panel, as the user would: a line (Enter is added unless enter is false) and/or a key", args: "{text?, key?: ctrl-c | ctrl-d | enter | tab | esc, enter?: bool, term?: shell id (default: the front one), id?: conversation id}", risk: Risk::Act },
    Op { name: "terminal_read", about: "What a shell shows on its screen now", args: "{term?, id?}", risk: Risk::Read },
    Op { name: "terminal_close", about: "Close a shell of the panel", args: "{term?, id?}", risk: Risk::Act },
    Op { name: "git_status", about: "Source control of a project's folder: the branch, the changed files (staged / unstaged), and how the last pull or push went", args: "{project?: id or name; default: the project of this conversation}", risk: Risk::Read },
    Op { name: "git_diff", about: "The diff of the changes (unstaged by default)", args: "{project?, paths?: [relative paths], staged?: bool}", risk: Risk::Read },
    Op { name: "git_log", about: "The latest commits", args: "{project?, limit?: default 20}", risk: Risk::Read },
    Op { name: "git_stage", about: "Stage files, as the + in Source Control", args: "{project?, paths?: [relative paths], all?: true}", risk: Risk::Act },
    Op { name: "git_unstage", about: "Take files out of the staged ones", args: "{project?, paths?, all?: true}", risk: Risk::Act },
    Op { name: "git_commit", about: "Commit the staged files (or every change with all: true) with a message that says what and why. It does not push", args: "{project?, message, all?: bool}", risk: Risk::Act },
    Op { name: "git_checkout", about: "Switch to a branch, or create it", args: "{project?, branch, create?: bool}", risk: Risk::Act },
    Op { name: "git_discard", about: "Throw away the changes of the given files for good. Ask the user first, then pass confirm", args: "{project?, paths: [relative paths], confirm: true}", risk: Risk::Act },
    Op { name: "git_sync", about: "Push (default) and/or pull the branch; it runs in the background, read the outcome as last_sync in git_status. Publishes the commits to the remote, so do it only when the user wants that", args: "{project?, push?: bool, pull?: bool}", risk: Risk::Act },
    Op { name: "create_issue", about: "Open a team issue in a team project, in the name of the signed-in user; the team members see it", args: "{project: team project id from team_overview, title, body?: markdown, kind?: 需求 | Bug | 其他}", risk: Risk::Act },
    Op { name: "todo_issue", about: "Mark the signed-in user's to-do of an issue done (or open again); only works for an issue assigned to them", args: "{id: issue id, done?: bool, default true}", risk: Risk::Act },
];

pub fn list() -> Value {
    let ops: Vec<Value> = OPS.iter().map(|o| json!({"op": o.name, "about": o.about, "args": o.args, "risk": format!("{:?}", o.risk).to_lowercase()})).collect();
    json!({"version": VERSION, "ops": ops})
}

const MAX_AUDIO: u64 = 20 << 20;

/// Reads one local audio file and returns what is said in it. Only decodes and recognizes; the file is not changed.
fn transcribe_file(path: &str) -> Result<Value, String> {
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err("\"path\" must be an absolute path".into());
    }
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !["m4a", "mp4", "aac", "mp3", "wav", "ogg", "oga", "flac"].contains(&ext.as_str()) {
        return Err(format!("{path} is not a supported audio file (m4a, mp3, wav, ogg, flac)"));
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("cannot read {path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }
    if meta.len() > MAX_AUDIO {
        return Err("the audio file is larger than 20 MB".into());
    }
    let text = crate::voice_note::transcript(p)?;
    Ok(json!({"path": path, "text": text}))
}

type Reply = oneshot::Sender<Result<Value, String>>;
static PENDING: Mutex<Option<HashMap<u64, Reply>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Called by the window with the outcome of an `Event::AgentUi`.
pub fn reply(id: u64, result: Result<Value, String>) {
    if let Some(tx) = PENDING.lock().unwrap().as_mut().and_then(|m| m.remove(&id)) {
        let _ = tx.send(result);
    }
}

fn assignment_op(op: &str, a: &Value) -> Result<Value, String> {
    use crate::cli_store as db;
    let get = |k: &str| a[k].as_str().unwrap_or("").trim().to_string();
    let row = |x: &db::Assignment| json!({"id": x.id, "chat_id": x.chat_id, "chat_title": x.chat_title, "assignee": x.assignee, "reporter": x.reporter, "summary": x.summary, "status": x.status, "note": x.note, "created_ms": x.created, "updated_ms": x.updated});
    match op {
        "assignments" => {
            let chat = Some(get("chat_id")).filter(|c| !c.is_empty());
            let all = a["all"].as_bool().unwrap_or(false);
            Ok(json!({"assignments": db::assignments(chat.as_deref(), !all).iter().map(row).collect::<Vec<_>>()}))
        }
        "assign" => {
            let (chat, assignee, summary) = (get("chat_id"), get("assignee"), get("summary"));
            if chat.is_empty() || assignee.is_empty() || summary.is_empty() {
                return Err("chat_id, assignee and summary are required".into());
            }
            let id = db::add_assignment(&chat, &get("chat_title"), &assignee, &get("reporter"), &summary).ok_or("could not save")?;
            Ok(json!({"id": id, "status": "open"}))
        }
        _ => {
            let id = a["id"].as_i64().ok_or("\"id\" is required")?;
            let (status, note) = (Some(get("status")).filter(|s| !s.is_empty()), a["note"].as_str().map(str::to_owned));
            if db::update_assignment(id, status.as_deref(), note.as_deref()) { Ok(json!({"id": id, "ok": true})) } else { Err("nothing changed: unknown id, or status is not open, done or cancelled".into()) }
        }
    }
}

fn text(v: &Value) -> Value {
    json!({"text": serde_json::to_string_pretty(v).unwrap_or_default()})
}

/// Handles one `v9/app` request. Operations that touch the window are handed to it as an event.
pub(crate) async fn call(emit: &Emit, thread: &str, params: &Value) -> Result<Value, RpcError> {
    call_if(crate::local::agent_app(), emit, thread, params).await
}

pub(crate) async fn call_if(allowed: bool, emit: &Emit, thread: &str, params: &Value) -> Result<Value, RpcError> {
    if !allowed {
        return Err(RpcError::internal("the user has not allowed agents to operate the app (Settings > Agents)"));
    }
    let op = params["op"].as_str().unwrap_or("");
    if op == "list" {
        return Ok(text(&list()));
    }
    if !OPS.iter().any(|o| o.name == op) {
        return Err(RpcError::internal(format!("unknown operation {op:?}: call op \"list\" to see them")));
    }
    if op == "transcribe_audio" {
        let path = params["args"]["path"].as_str().ok_or_else(|| RpcError::internal("\"path\" is required"))?.to_string();
        let done = tokio::task::spawn_blocking(move || transcribe_file(&path)).await;
        return match done {
            Ok(Ok(v)) => Ok(text(&v)),
            Ok(Err(e)) => Err(RpcError::internal(e)),
            Err(_) => Err(RpcError::internal("speech recognition stopped unexpectedly")),
        };
    }
    if matches!(op, "assignments" | "assign" | "assignment_update") {
        // bookkeeping in the client's own database: no window is needed
        let (op, a) = (op.to_string(), params["args"].clone());
        let done = tokio::task::spawn_blocking(move || assignment_op(&op, &a)).await;
        return match done {
            Ok(Ok(v)) => Ok(text(&v)),
            Ok(Err(e)) => Err(RpcError::internal(e)),
            Err(_) => Err(RpcError::internal("the database stopped unexpectedly")),
        };
    }
    let args = if params["args"].is_object() { params["args"].clone() } else { json!({}) };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    PENDING.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, tx);
    emit.event(Event::AgentUi { thread: thread.to_string(), id, op: op.to_string(), args });
    match tokio::time::timeout(Duration::from_secs(15), rx).await {
        Ok(Ok(Ok(v))) => Ok(text(&v)),
        Ok(Ok(Err(e))) => Err(RpcError::internal(e)),
        Ok(Err(_)) => Err(RpcError::internal("the window did not answer")),
        Err(_) => {
            PENDING.lock().unwrap().as_mut().map(|m| m.remove(&id));
            Err(RpcError::internal("the window did not answer in time"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_operation_is_listed_once() {
        let l = list();
        let names: Vec<&str> = l["ops"].as_array().unwrap().iter().map(|o| o["op"].as_str().unwrap()).collect();
        assert_eq!(names.len(), OPS.len());
        assert!(names.contains(&"state") && names.contains(&"prefill_prompt") && names.contains(&"spawn_thread"));
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
    }

    #[test]
    fn transcribe_audio_rejects_bad_files() {
        assert!(transcribe_file("relative.m4a").is_err());
        assert!(transcribe_file("/etc/passwd").unwrap_err().contains("not a supported audio"));
        assert!(transcribe_file("/nonexistent/none.m4a").is_err());
        let big = std::env::temp_dir().join(format!("v9-big-{}.wav", std::process::id()));
        std::fs::File::create(&big).unwrap().set_len(MAX_AUDIO + 1).unwrap();
        let e = transcribe_file(big.to_str().unwrap()).unwrap_err();
        let _ = std::fs::remove_file(&big);
        assert!(e.contains("20 MB"));
    }
}

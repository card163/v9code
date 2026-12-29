//! More operations of the app that an agent (a bot, a thread's agent) can carry out: manage
//! conversations, projects and the bots themselves. They are the same things the user does with the
//! mouse, reached through the same `Action`s and state functions, so the app behaves as if the user had
//! done it. Whatever cannot be undone needs `"confirm": true`, so that it is never done by accident.

use serde_json::{json, Value};

use super::*;

/// How many animal faces the bot picture sheet has.
const BOT_AVATARS: u8 = 20;

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn need<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    text(args, key).ok_or_else(|| format!("\"{key}\" is required"))
}

fn confirmed(args: &Value, what: &str) -> Result<(), String> {
    if args["confirm"].as_bool() == Some(true) {
        Ok(())
    } else {
        Err(format!("{what} cannot be undone: ask the user, then call again with \"confirm\": true"))
    }
}

impl App {
    /// The operations in this file; `None` when `op` is not one of them.
    pub(super) fn run_more_op(&mut self, thread: &str, op: &str, args: &Value) -> Option<Result<Value, String>> {
        Some(match op {
            "stop_thread" => self.op_stop(args),
            "rename_thread" => self.op_rename(args),
            "delete_thread" => self.op_delete(thread, args),
            "compact_thread" => self.op_compact(args),
            "switch_agent" => self.op_switch_agent(args),
            "add_project" => self.op_add_project(args),
            "update_project" => self.op_update_project(args),
            "remove_project" => self.op_remove_project(args),
            "list_bots" => Ok(self.op_list_bots()),
            "create_bot" => self.op_save_bot(None, args),
            "update_bot" => self.op_save_bot(Some(()), args),
            "delete_bot" => self.op_delete_bot(args),
            "join_thread" | "leave_thread" => self.op_resident(thread, op, args),
            "terminal_list" | "terminal_open" | "terminal_send" | "terminal_read" | "terminal_close" => self.op_terminal(thread, op, args),
            "git_status" | "git_diff" | "git_log" | "git_stage" | "git_unstage" | "git_commit" | "git_checkout" | "git_discard" | "git_sync" => self.op_git(thread, op, args),
            "create_issue" => self.op_create_issue(args),
            "todo_issue" => self.op_todo_issue(args),
            _ => return None,
        })
    }

    fn visible_id(&self, args: &Value) -> Result<String, String> {
        let id = need(args, "id")?;
        // an id, or the title when it is the only one
        if self.state.thread(id).is_some() {
            return Ok(id.to_string());
        }
        Err(format!("no thread {id}: see list_threads for the ids"))
    }

    fn op_stop(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.visible_id(args)?;
        let busy = self.state.thread(&id).is_some_and(|t| t.busy || t.connecting);
        self.apply(Action::Stop(id.clone()));
        Ok(json!({"id": id, "was_busy": busy}))
    }

    fn op_rename(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.visible_id(args)?;
        let title = need(args, "title")?;
        let title: String = title.lines().next().unwrap_or("").chars().take(80).collect();
        let t = self.state.thread_mut(&id).ok_or("no such thread")?;
        t.title = title.clone();
        t.title_given = true;
        self.dirty = true;
        self.save_soon(true);
        Ok(json!({"id": id, "title": title}))
    }

    fn op_delete(&mut self, caller: &str, args: &Value) -> Result<Value, String> {
        let id = self.visible_id(args)?;
        if id == caller {
            return Err("you cannot delete the conversation you are working in".into());
        }
        let title = self.state.thread(&id).map(|t| t.title.clone()).unwrap_or_default();
        confirmed(args, &format!("deleting the conversation {title:?}"))?;
        self.apply(Action::DeleteThread(id.clone()));
        self.save_soon(true);
        Ok(json!({"deleted": id}))
    }

    fn op_compact(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.visible_id(args)?;
        let t = self.state.thread(&id).ok_or("no such thread")?;
        if t.busy || !t.live {
            return Err("the conversation is busy or not running: try again when it is idle".into());
        }
        self.apply(Action::Compact(id.clone()));
        Ok(json!({"id": id, "compacting": true}))
    }

    fn op_switch_agent(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.visible_id(args)?;
        let want = need(args, "agent")?;
        let names: Vec<String> = self.state.connections.iter().map(|c| c.name.clone()).collect();
        let conn = self.state.connections.iter().find(|c| c.id == want || c.name.eq_ignore_ascii_case(want))
            .map(|c| c.id.clone()).ok_or_else(|| format!("no agent {want:?}: use one of {names:?}"))?;
        if self.state.thread(&id).is_some_and(|t| t.busy) {
            return Err("the conversation is busy: try again when it is idle".into());
        }
        self.apply(Action::SwitchAgent { thread: id.clone(), connection: conn.clone() });
        Ok(json!({"id": id, "agent": conn}))
    }

    fn project_folders(args: &Value) -> Result<Vec<String>, String> {
        let mut paths: Vec<String> = Vec::new();
        if let Some(p) = text(args, "path") {
            paths.push(p.to_string());
        }
        if let Some(more) = args["extra"].as_array() {
            paths.extend(more.iter().filter_map(|p| p.as_str()).map(str::to_string));
        }
        let paths: Vec<String> = paths.into_iter().map(|p| p.trim().trim_end_matches('/').to_string()).filter(|p| !p.is_empty()).collect();
        if let Some(bad) = paths.iter().find(|p| !p.starts_with('/') && !p.starts_with('~') && p.chars().nth(1) != Some(':')) {
            return Err(format!("{bad:?} is not an absolute folder path"));
        }
        Ok(paths)
    }

    fn op_add_project(&mut self, args: &Value) -> Result<Value, String> {
        let mut paths = Self::project_folders(args)?.into_iter();
        let path = paths.next().ok_or("\"path\" (the project folder) is required")?;
        if self.state.projects.iter().any(|p| p.path == path) {
            return Err(format!("{path} is already a project: see list_projects"));
        }
        let name = text(args, "name").map(str::to_string)
            .unwrap_or_else(|| path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("project").to_string());
        let pr = Project { id: new_id(), name, path, extra: paths.collect(), pinned: false };
        let id = pr.id.clone();
        self.state.projects.push(pr);
        self.dirty = true;
        self.save_soon(true);
        Ok(json!({"id": id}))
    }

    fn project_id(&self, args: &Value) -> Result<String, String> {
        let want = need(args, "id")?;
        self.state.projects.iter().find(|p| p.id == want || p.name.eq_ignore_ascii_case(want)).map(|p| p.id.clone())
            .ok_or_else(|| format!("no project {want:?}: see list_projects"))
    }

    fn op_update_project(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.project_id(args)?;
        let folders = if args.get("path").is_some() || args.get("extra").is_some() { Some(Self::project_folders(args)?) } else { None };
        let pr = self.state.projects.iter_mut().find(|p| p.id == id).ok_or("no such project")?;
        if let Some(name) = text(args, "name") {
            pr.name = name.to_string();
        }
        if let Some(mut paths) = folders.filter(|p| !p.is_empty()) {
            pr.path = paths.remove(0);
            pr.extra = paths;
        }
        if let Some(pin) = args["pinned"].as_bool() {
            pr.pinned = pin;
        }
        let out = json!({"id": pr.id, "name": pr.name, "path": pr.path, "extra": pr.extra, "pinned": pr.pinned});
        self.dirty = true;
        self.save_soon(true);
        Ok(out)
    }

    fn op_remove_project(&mut self, args: &Value) -> Result<Value, String> {
        let id = self.project_id(args)?;
        let name = self.state.project(&id).map(|p| p.name.clone()).unwrap_or_default();
        confirmed(args, &format!("removing the project {name:?} from the app (its folder and files stay)"))?;
        self.apply(Action::RemoveProject(id.clone()));
        self.save_soon(true);
        Ok(json!({"removed": id}))
    }

    fn op_list_bots(&self) -> Value {
        let bots: Vec<Value> = self.state.bot.profiles.iter()
            .map(|b| json!({"id": b.id, "name": b.name, "mention": format!("@{}", b.mention()), "instructions": b.instructions, "agent": b.connection, "model": b.model, "avatar": b.avatar}))
            .collect();
        json!({"bots": bots, "avatars": format!("0..{}", BOT_AVATARS - 1)})
    }

    /// Writes bot profiles back the way the editor does: the conversation on screen stays where it is.
    fn store_bots(&mut self, mut bots: crate::model::Bots) {
        let current = self.state.active_bot_id().and_then(|id| bots.profiles.iter().position(|b| b.id == id));
        bots.enabled = current.is_some();
        if let Some(i) = current {
            bots.selected = i;
        } else {
            bots.selected = bots.selected.min(bots.profiles.len().saturating_sub(1));
        }
        self.switch_bots(bots);
        self.save_soon(true);
    }

    fn bot_index(&self, args: &Value) -> Result<usize, String> {
        let want = need(args, "id")?;
        self.state.bot.profiles.iter().position(|b| b.id == want || b.name.eq_ignore_ascii_case(want) || format!("@{}", b.mention()).eq_ignore_ascii_case(want))
            .ok_or_else(|| format!("no bot {want:?}: see list_bots"))
    }

    fn op_save_bot(&mut self, update: Option<()>, args: &Value) -> Result<Value, String> {
        let mut bots = self.state.bot.clone();
        let index = match update {
            Some(()) => self.bot_index(args)?,
            None => {
                bots.profiles.push(crate::model::Bot::default());
                bots.profiles.len() - 1
            }
        };
        let others: Vec<String> = bots.profiles.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, b)| b.mention().to_lowercase()).collect();
        let bot = &mut bots.profiles[index];
        if let Some(name) = text(args, "name") {
            bot.name = name.to_string();
        }
        if let Some(i) = text(args, "instructions") {
            bot.instructions = i.to_string();
        }
        if let Some(a) = args["avatar"].as_u64() {
            if a >= BOT_AVATARS as u64 {
                return Err(format!("\"avatar\" is 0..{}", BOT_AVATARS - 1));
            }
            bot.avatar = a as u8;
        }
        if let Some(want) = text(args, "agent") {
            let c = self.state.connections.iter().find(|c| c.id == want || c.name.eq_ignore_ascii_case(want))
                .ok_or_else(|| format!("no agent {want:?}: see \"agents\" in op state"))?;
            bot.connection = Some(c.id.clone());
        }
        if args.get("model").is_some() {
            bot.model = text(args, "model").map(str::to_string);
        }
        if bot.name.trim().is_empty() || bot.instructions.trim().is_empty() {
            return Err("a bot needs a \"name\" and its \"instructions\" (the role it plays)".into());
        }
        if bot.mention().is_empty() || others.contains(&bot.mention().to_lowercase()) {
            return Err(format!("another bot is already called {:?}: choose another name", bot.name));
        }
        let out = json!({"id": bot.id, "name": bot.name, "mention": format!("@{}", bot.mention())});
        self.store_bots(bots);
        Ok(out)
    }

    fn op_delete_bot(&mut self, args: &Value) -> Result<Value, String> {
        let index = self.bot_index(args)?;
        let name = self.state.bot.profiles[index].name.clone();
        confirmed(args, &format!("deleting the bot {name:?}"))?;
        let mut bots = self.state.bot.clone();
        let gone = bots.profiles.remove(index);
        // what was selected stays selected
        if bots.selected > index {
            bots.selected -= 1;
        }
        self.store_bots(bots);
        Ok(json!({"deleted": gone.id}))
    }

    /// The thread whose terminals are meant: "id", else the caller.
    fn terminal_owner(&self, caller: &str, args: &Value) -> Result<String, String> {
        let id = text(args, "id").unwrap_or(caller).to_string();
        let t = self.state.thread(&id).ok_or_else(|| format!("no thread {id}: see list_threads"))?;
        if !t.live {
            return Err("the agent of that conversation is not running, so it has no shell: send it a message first".into());
        }
        Ok(id)
    }

    fn op_terminal(&mut self, caller: &str, op: &str, args: &Value) -> Result<Value, String> {
        let id = self.terminal_owner(caller, args)?;
        let t = self.state.thread(&id).ok_or("no such thread")?;
        let pick = |t: &crate::model::Thread| -> Result<String, String> {
            let want = text(args, "term").map(str::to_string).or_else(|| t.active_term.clone());
            want.filter(|w| t.terminals.iter().any(|x| &x.id == w)).ok_or_else(|| "no such terminal: see terminal_list (or terminal_open)".to_string())
        };
        match op {
            "terminal_list" => Ok(json!({"thread": id, "active": t.active_term, "starting": t.term_starting, "error": t.terminal_error,
                "terminals": t.terminals.iter().map(|x| json!({"id": x.id, "name": x.name, "exited": x.exit})).collect::<Vec<_>>()})),
            "terminal_open" => {
                self.new_terminal(&id);
                Ok(json!({"thread": id, "note": "starting; it appears in terminal_list in a moment"}))
            }
            "terminal_read" => {
                let term = pick(t)?;
                let x = t.terminals.iter().find(|x| x.id == term).ok_or("no such terminal")?;
                let screen = x.parser.lock().unwrap().screen().contents();
                let screen = screen.trim_end().to_string();
                Ok(json!({"term": term, "exited": x.exit, "screen": screen}))
            }
            "terminal_send" => {
                let term = pick(t)?;
                if t.terminals.iter().find(|x| x.id == term).is_some_and(|x| x.exit.is_some()) {
                    return Err("that shell has ended: open another with terminal_open".into());
                }
                let mut data: Vec<u8> = Vec::new();
                match text(args, "key") {
                    Some("ctrl-c") => data.push(3),
                    Some("ctrl-d") => data.push(4),
                    Some("enter") => data.push(b'\r'),
                    Some("tab") => data.push(b'\t'),
                    Some("esc") => data.push(27),
                    Some(other) => return Err(format!("unknown key {other:?}: ctrl-c, ctrl-d, enter, tab or esc")),
                    None => {}
                }
                if let Some(line) = args["text"].as_str() {
                    data.extend(line.as_bytes());
                    if args["enter"].as_bool().unwrap_or(true) {
                        data.push(b'\r');
                    }
                }
                if data.is_empty() {
                    return Err("give \"text\" or \"key\"".into());
                }
                self.apply(Action::TermInput { thread: id.clone(), id: term.clone(), data });
                Ok(json!({"term": term, "note": "sent; read the screen with terminal_read after a moment"}))
            }
            _ => {
                let term = pick(t)?;
                self.apply(Action::CloseTerm(id, term.clone()));
                Ok(json!({"closed": term}))
            }
        }
    }

    fn op_git(&mut self, caller: &str, op: &str, args: &Value) -> Result<Value, String> {
        let project = text(args, "project").map(str::to_string)
            .or_else(|| self.state.thread(caller).and_then(|t| t.project.clone()))
            .or_else(|| self.code.project.clone())
            .ok_or("no project: give \"project\" (id or name, see list_projects)")?;
        let pr = self.state.projects.iter().find(|p| p.id == project || p.name.eq_ignore_ascii_case(&project))
            .ok_or_else(|| format!("no project {project:?}: see list_projects"))?;
        let dir = std::path::PathBuf::from(&pr.path);
        let out = crate::scm::agent::op(&dir, op, args)?;
        if !matches!(op, "git_status" | "git_diff" | "git_log") {
            // the Source Control panel shows what was done
            self.scm.refresh();
            self.dirty = true;
        }
        Ok(out)
    }

    fn op_create_issue(&mut self, args: &Value) -> Result<Value, String> {
        let project = args["project"].as_u64().ok_or("\"project\" is required: a team project id from team_overview")?;
        let kind = text(args, "kind").unwrap_or("需求");
        let session = self.account.session();
        self.teams.agent_publish(session, project, kind, need(args, "title")?, args["body"].as_str().unwrap_or(""))
    }

    fn op_todo_issue(&mut self, args: &Value) -> Result<Value, String> {
        let id = args["id"].as_u64().ok_or("\"id\" is required")?;
        let session = self.account.session();
        self.teams.agent_todo(session, id, args["done"].as_bool().unwrap_or(true))
    }

    /// A bot stays in a conversation (listens in, chimes in without an @), or goes.
    fn op_resident(&mut self, caller: &str, op: &str, args: &Value) -> Result<Value, String> {
        let source = text(args, "id").map(str::to_string)
            .or_else(|| self.state.thread(caller).and_then(|t| t.serves.clone()))
            .ok_or("\"id\" (the conversation) is required")?;
        let t = self.state.thread(&source).ok_or_else(|| format!("no thread {source}: see list_threads"))?;
        if t.bot_id.is_some() || t.remote.is_some() {
            return Err("a bot cannot stay in a bot's own conversation or in a remote one".into());
        }
        let bot = match text(args, "bot") {
            Some(_) => self.state.bot.profiles[self.bot_index(&json!({"id": text(args, "bot")}))?].id.clone(),
            None => self.state.thread(caller).and_then(|t| t.bot_id.clone()).ok_or("\"bot\" is required")?,
        };
        let stay = op == "join_thread";
        self.set_resident(&source, &bot, stay);
        Ok(json!({"thread": source, "bot": bot, "resident": stay}))
    }
}

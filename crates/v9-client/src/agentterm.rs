//! Terminals as a tool of the agent (`v9/terminal`, reached through the proxy's `terminal` tool).
//! An agent works in terminals of its own: named shells that run unseen on this computer, as many as
//! it needs (a dev server in one, the tests in another). It reads their screens, types into them,
//! presses keys and waits for output, so it can drive `ssh`, `vim`, a REPL or a server. Only when
//! the user has to take part (a password, a login, a question only they can answer) does the agent
//! `show` one: it then appears in the terminal panel, where the user types into it as well.
//! Off unless the user turns it on in Settings; typing asks the user first.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::oneshot;
use v9_core::rpc::RpcError;

use crate::local::{self, Shells};
use crate::model::{Event, OptionRow};
use crate::runtime::Emit;

const ALLOW: &str = "allow_once";
const ALLOW_THREAD: &str = "allow_always";
const DENY: &str = "reject_once";
const MAX_TYPED: usize = 20_000;
/// Terminals one thread's agent may have at a time.
const MAX_TERMINALS: usize = 8;
const DEFAULT_NAME: &str = "main";

pub(crate) struct AgentTerm {
    shells: Arc<Shells>,
    thread: String,
    root: Option<PathBuf>,
    emit: Emit,
    /// The agent's names for its terminals, and the shell behind each.
    names: Mutex<HashMap<String, String>>,
    asks: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    /// The user chose "allow for this thread".
    trusted: AtomicBool,
    next: AtomicU64,
    /// Replaces the Settings switch (tests, which must not share a process-wide flag).
    forced: Option<bool>,
}

impl AgentTerm {
    pub fn new(shells: Arc<Shells>, thread: String, root: Option<PathBuf>, emit: Emit) -> AgentTerm {
        AgentTerm { shells, thread, root, emit, names: Mutex::default(), asks: Mutex::default(), trusted: AtomicBool::new(false), next: AtomicU64::new(1), forced: None }
    }

    #[cfg(test)]
    pub fn forced(mut self, on: bool) -> AgentTerm {
        self.forced = Some(on);
        self
    }

    /// The user's answer to a question of ours; false if the request was not ours.
    pub fn answer(&self, req: &str, option: Option<String>) -> bool {
        match self.asks.lock().unwrap().remove(req) {
            Some(tx) => {
                let _ = tx.send(option);
                true
            }
            None => false,
        }
    }

    async fn confirm(&self, title: String) -> bool {
        if self.trusted.load(Ordering::Relaxed) {
            return true;
        }
        let req = format!("v9term-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.asks.lock().unwrap().insert(req.clone(), tx);
        let options = vec![
            OptionRow { id: ALLOW.into(), name: "Allow".into(), kind: ALLOW.into() },
            OptionRow { id: ALLOW_THREAD.into(), name: "Allow for this thread".into(), kind: ALLOW_THREAD.into() },
            OptionRow { id: DENY.into(), name: "Deny".into(), kind: DENY.into() },
        ];
        self.emit.event(Event::Permission { thread: self.thread.clone(), req, title, options });
        match rx.await.ok().flatten().as_deref() {
            Some(ALLOW) => true,
            Some(ALLOW_THREAD) => {
                self.trusted.store(true, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }

    /// The live shell the agent named, forgetting one that has exited.
    fn find(&self, name: &str) -> Option<String> {
        let mut names = self.names.lock().unwrap();
        let id = names.get(name)?.clone();
        if self.shells.alive(&id) {
            Some(id)
        } else {
            names.remove(name);
            None
        }
    }

    /// The shells the agent started.
    fn owned(&self) -> Vec<(String, String)> {
        let known: Vec<(String, String)> = self.names.lock().unwrap().iter().map(|(n, i)| (n.clone(), i.clone())).collect();
        known.into_iter().filter(|(_, i)| self.shells.alive(i)).collect()
    }

    /// The tabs the user opened in the terminal panel, in order: "panel 1", "panel 2", ...
    fn panel_ids(&self) -> Vec<String> {
        let owned: Vec<String> = self.owned().into_iter().map(|(_, i)| i).collect();
        self.shells.ids().into_iter().filter(|i| !owned.contains(i)).collect()
    }

    /// What the agent calls a shell: its own name for it, or "panel N" for one of the user's tabs.
    fn label_of(&self, id: &str) -> String {
        if let Some((n, _)) = self.owned().into_iter().find(|(_, i)| i == id) {
            return n;
        }
        let at = self.panel_ids().iter().position(|i| i == id).unwrap_or(0);
        format!("panel {}", at + 1)
    }

    /// "panel", "panel 2", "panel-2" or "panel2" is a tab of the user's.
    fn panel_index(name: &str) -> Option<usize> {
        let rest = name.trim().to_lowercase().strip_prefix("panel")?.trim_start_matches(|c: char| c == ' ' || c == '-' || c == '_').to_string();
        if rest.is_empty() { Some(0) } else { rest.parse::<usize>().ok().filter(|n| *n >= 1).map(|n| n - 1) }
    }

    /// The shell a name stands for: one of the agent's, or one of the user's panel tabs.
    fn lookup(&self, name: &str) -> Option<String> {
        self.find(name).or_else(|| Self::panel_index(name).and_then(|n| self.panel_ids().get(n).cloned()))
    }

    /// The shell behind `name`, started unseen when there is none. `cwd` is where a new one starts.
    fn terminal(&self, name: &str, cwd: Option<&str>) -> Result<String, String> {
        if let Some(id) = self.lookup(name) {
            return Ok(id);
        }
        if Self::panel_index(name).is_some() {
            return Err(format!("the user has no terminal tab {name:?} (call list)"));
        }
        let live = self.owned();
        if live.len() >= MAX_TERMINALS {
            let names: Vec<String> = live.into_iter().map(|(n, _)| n).collect();
            return Err(format!("{MAX_TERMINALS} terminals are open ({}): close one first", names.join(", ")));
        }
        let home = || dirs::home_dir().unwrap_or_else(|| "/".into());
        let dir = match cwd {
            Some(c) => {
                let p = PathBuf::from(c);
                let p = if p.is_absolute() { p } else { self.root.clone().unwrap_or_else(home).join(p) };
                if !p.is_dir() {
                    return Err(format!("{c} is not a folder on the user's computer"));
                }
                p
            }
            None => self.root.clone().unwrap_or_else(home),
        };
        let id = self.shells.open_hidden(&self.thread, &dir, 120, 32, self.emit.clone())?;
        self.names.lock().unwrap().insert(name.to_string(), id.clone());
        Ok(id)
    }

    /// For looking: no name means the terminal the user has in front in the panel, if it is showing one.
    fn looked_at(&self, explicit: Option<&str>) -> Option<String> {
        match explicit {
            Some(n) => self.lookup(n),
            None => local::panel_front(&self.thread).filter(|i| self.shells.alive(i)).or_else(|| self.lookup(DEFAULT_NAME)),
        }
    }

    fn screen(&self, id: &str) -> String {
        let label = self.label_of(id);
        let whose = if self.owned().iter().any(|(_, i)| i == id) { "" } else { " — a tab the user opened" };
        match self.shells.read(id) {
            Some((text, (row, col))) => {
                let shown = if self.shells.is_visible(id) { ", shown in the user's panel" } else { "" };
                let mut out = format!("[terminal {label}{whose}{shown}]\n{}\n[cursor: row {}, column {}]", if text.is_empty() { "(the screen is empty)" } else { &text }, row + 1, col + 1);
                let last = text.lines().last().unwrap_or("").to_lowercase();
                if ["password", "passphrase", "verification code", "one-time", "2fa", "[y/n]", "(yes/no"].iter().any(|k| last.contains(k)) {
                    out.push_str("\n[this looks like a prompt for the user: use action \"show\" so they can answer it]");
                }
                out
            }
            None => format!("[terminal {label}] (the shell has exited)"),
        }
    }

    /// Returns once the screen has not changed for `idle`, or after `limit`, or when `until` shows.
    async fn settle(&self, id: &str, idle: Duration, limit: Duration, until: Option<&str>) -> bool {
        let start = Instant::now();
        let mut last = self.shells.read(id).map(|s| s.0);
        let mut since = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let now = self.shells.read(id).map(|s| s.0);
            if let (Some(want), Some(text)) = (until, &now) {
                if text.contains(want) {
                    return true;
                }
            }
            let gone = now.is_none();
            if now != last {
                last = now;
                since = Instant::now();
            } else if until.is_none() && since.elapsed() >= idle {
                return true;
            }
            if gone || start.elapsed() >= limit {
                return until.is_none();
            }
        }
    }

    /// Puts the shell in front in the terminal panel, where the user sees and types into it.
    fn show(&self, id: &str, name: Option<String>) -> Result<(), String> {
        let (snapshot, rows, cols, was_shown) = self.shells.set_visible(id, true).ok_or("the shell has exited")?;
        self.emit.event(Event::TermOpened { thread: self.thread.clone(), id: id.to_string(), rows, cols, name });
        if !was_shown {
            // a panel that has never seen this shell catches up with its screen
            self.emit.event(Event::TermOutput { thread: self.thread.clone(), id: id.to_string(), data: snapshot });
        }
        self.emit.event(Event::TermReveal { thread: self.thread.clone() });
        Ok(())
    }

    pub async fn handle(&self, params: &Value) -> Result<Value, RpcError> {
        if !self.forced.unwrap_or_else(local::agent_terminal) {
            return Err(RpcError::internal("the user has not allowed agents to use terminals (Settings > Terminal)"));
        }
        let err = |m: String| RpcError::internal(m);
        let secs = |k: &str, default: u64, max: u64| Duration::from_secs(params[k].as_u64().unwrap_or(default).clamp(1, max));
        let explicit = params["terminal"].as_str().map(str::trim).filter(|n| !n.is_empty());
        let name = explicit.unwrap_or(DEFAULT_NAME).to_string();
        let action = params["action"].as_str().unwrap_or("");
        let missing = |n: &str| err(format!("no terminal named {n:?}: call list to see them"));
        let text = match action {
            "list" => {
                let front = local::panel_front(&self.thread);
                let mut rows = Vec::new();
                let mut mine = self.owned();
                mine.sort();
                for (n, id) in &mine {
                    let last = self.shells.read(id).map(|s| s.0.lines().last().unwrap_or("").to_string()).unwrap_or_default();
                    let shown = if self.shells.is_visible(id) { if front.as_deref() == Some(id.as_str()) { " (shown in the user's panel, in front)" } else { " (shown in the user's panel)" } } else { "" };
                    rows.push(format!("{n} — yours{shown}: {last}"));
                }
                for (i, id) in self.panel_ids().iter().enumerate() {
                    let last = self.shells.read(id).map(|s| s.0.lines().last().unwrap_or("").to_string()).unwrap_or_default();
                    let in_front = if front.as_deref() == Some(id.as_str()) { ", in front: what the user is looking at" } else { "" };
                    rows.push(format!("panel {} — a tab the user opened{in_front}: {last}", i + 1));
                }
                if rows.is_empty() { "(no terminals are open)".to_string() } else { rows.join("\n") }
            }
            "open" => {
                let id = self.terminal(&name, params["cwd"].as_str()).map_err(err)?;
                self.screen(&id)
            }
            "read" => {
                let id = self.looked_at(explicit).ok_or_else(|| missing(&name))?;
                self.screen(&id)
            }
            "send" => {
                let typed = params["text"].as_str().ok_or_else(|| err("\"text\" is required".into()))?;
                if typed.len() > MAX_TYPED {
                    return Err(err("\"text\" is too long".into()));
                }
                let enter = params["enter"].as_bool().unwrap_or(true);
                let shown: String = typed.chars().take(300).collect();
                let whose = if Self::panel_index(&name).is_some() { " (a tab you opened)" } else { "" };
                if !self.confirm(format!("Terminal {name}{whose}: {shown}{}", if enter { " ⏎" } else { "" })).await {
                    return Err(err("the user denied typing into the terminal".into()));
                }
                let id = self.terminal(&name, params["cwd"].as_str()).map_err(err)?;
                let mut data = typed.replace("\r\n", "\n").replace('\n', "\r").into_bytes();
                if enter {
                    data.push(b'\r');
                }
                self.shells.input(&id, &data);
                self.settle(&id, Duration::from_millis(700), secs("wait_secs", 5, 60), None).await;
                self.screen(&id)
            }
            "key" => {
                let key = params["key"].as_str().ok_or_else(|| err("\"key\" is required".into()))?;
                let bytes = key_bytes(key).ok_or_else(|| err(format!("unknown key {key:?}")))?;
                if !self.confirm(format!("Terminal {name}: press {key}")).await {
                    return Err(err("the user denied typing into the terminal".into()));
                }
                let id = self.lookup(&name).ok_or_else(|| missing(&name))?;
                self.shells.input(&id, &bytes);
                self.settle(&id, Duration::from_millis(500), secs("wait_secs", 3, 60), None).await;
                self.screen(&id)
            }
            "wait" => {
                let id = self.looked_at(explicit).ok_or_else(|| missing(&name))?;
                let until = params["until"].as_str().filter(|u| !u.is_empty());
                let idle = Duration::from_millis(params["idle_ms"].as_u64().unwrap_or(1000).clamp(100, 30_000));
                let met = self.settle(&id, idle, secs("timeout_secs", 15, 300), until).await;
                let note = match (until, met) {
                    (Some(u), true) => format!("[found {u:?}]\n"),
                    (Some(u), false) => format!("[timed out waiting for {u:?}]\n"),
                    (None, false) => "[still changing when the time ran out]\n".into(),
                    _ => String::new(),
                };
                format!("{note}{}", self.screen(&id))
            }
            "show" => {
                let id = self.lookup(&name).ok_or_else(|| missing(&name))?;
                let mine = self.owned().iter().any(|(_, i)| *i == id);
                self.show(&id, mine.then(|| name.clone())).map_err(err)?;
                format!("[terminal {name} is now in front in the user's terminal panel: they can see it and type into it. Use read or wait to see what they did.]")
            }
            "close" => {
                if Self::panel_index(&name).is_some() && self.find(&name).is_none() {
                    return Err(err("panel terminals are tabs the user opened: only they close them".into()));
                }
                let id = self.names.lock().unwrap().remove(&name).ok_or_else(|| missing(&name))?;
                self.shells.close(&id);
                format!("[terminal {name} closed]")
            }
            other => return Err(err(format!("unknown terminal action {other:?}: use list, open, read, send, key, wait, show or close"))),
        };
        Ok(json!({"text": text}))
    }
}

/// Key names an agent may press: Enter, Tab, Escape, Backspace, arrows, Home, End, Ctrl+A..Z.
pub fn key_bytes(name: &str) -> Option<Vec<u8>> {
    let lower = name.trim().to_ascii_lowercase();
    let fixed: &[u8] = match lower.as_str() {
        "enter" | "return" => b"\r",
        "tab" => b"\t",
        "escape" | "esc" => b"\x1b",
        "backspace" => b"\x7f",
        "delete" => b"\x1b[3~",
        "up" | "arrowup" => b"\x1b[A",
        "down" | "arrowdown" => b"\x1b[B",
        "right" | "arrowright" => b"\x1b[C",
        "left" | "arrowleft" => b"\x1b[D",
        "home" => b"\x1b[H",
        "end" => b"\x1b[F",
        "pageup" => b"\x1b[5~",
        "pagedown" => b"\x1b[6~",
        "space" => b" ",
        _ => {
            let letter = lower.strip_prefix("ctrl+").or_else(|| lower.strip_prefix("ctrl-")).or_else(|| lower.strip_prefix("c-"))?;
            let c = letter.chars().next().filter(|c| c.is_ascii_lowercase() && letter.len() == 1)?;
            return Some(vec![c as u8 & 0x1f]);
        }
    };
    Some(fixed.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key_bytes("Ctrl+C"), Some(vec![3]));
        assert_eq!(key_bytes("ctrl-d"), Some(vec![4]));
        assert_eq!(key_bytes("Enter"), Some(b"\r".to_vec()));
        assert_eq!(key_bytes("ArrowUp"), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes("Ctrl+Shift+C"), None);
        assert_eq!(key_bytes("F13"), None);
    }
}

//! Shell terminals on the proxy's machine, driven over ACP extension messages.
//!
//! | message | direction | params |
//! |---|---|---|
//! | `_v9/terminal/open` (request) | client → proxy | `sessionId`, `cols`, `rows` → `{terminalId}` |
//! | `_v9/terminal/input` (notification) | client → proxy | `terminalId`, `data` (base64) |
//! | `_v9/terminal/resize` (notification) | client → proxy | `terminalId`, `cols`, `rows` |
//! | `_v9/terminal/close` (request) | client → proxy | `terminalId` → `{}` |
//! | `_v9/terminal/output` (notification) | proxy → client | `terminalId`, `data` (base64) |
//! | `_v9/terminal/exit` (notification) | proxy → client | `terminalId`, `code` |
//!
//! Terminals belong to one client connection and die with it. Data is base64 because a
//! read can end in the middle of a UTF-8 character.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use v9_core::rpc::{Msg, RpcError};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

struct Term {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

pub struct Terminals {
    terms: Arc<Mutex<HashMap<String, Term>>>,
    out: UnboundedSender<String>,
    next: std::sync::atomic::AtomicU64,
    shell: Option<String>,
}

impl Terminals {
    /// `out` receives the notification lines for the client. `shell` overrides `$SHELL`.
    pub fn new(out: UnboundedSender<String>, shell: Option<String>) -> Terminals {
        Terminals { terms: Default::default(), out, next: Default::default(), shell }
    }

    fn size(cols: u64, rows: u64) -> PtySize {
        PtySize { rows: rows.clamp(1, 200) as u16, cols: cols.clamp(1, 500) as u16, pixel_width: 0, pixel_height: 0 }
    }

    pub fn open(&self, cwd: &str, cols: u64, rows: u64) -> Result<String, String> {
        let pair = native_pty_system().openpty(Self::size(cols, rows)).map_err(|e| format!("cannot open a terminal: {e}"))?;
        let shell = self.shell.clone().or_else(|| std::env::var("SHELL").ok()).unwrap_or_else(|| "/bin/sh".into());
        let mut cmd = CommandBuilder::new(&shell);
        if Path::new(cwd).is_dir() {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("V9_TERMINAL", "1");
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| format!("cannot start {shell}: {e}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let id = format!("t{}", self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        let killer = child.clone_killer();
        self.terms.lock().unwrap().insert(id.clone(), Term { master: pair.master, writer, killer });

        let (out, tid, terms) = (self.out.clone(), id.clone(), self.terms.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let note = Msg::Notification { method: "_v9/terminal/output".into(), params: json!({"terminalId": tid, "data": B64.encode(&buf[..n])}) };
                if out.send(note.to_line()).is_err() {
                    break;
                }
            }
            let code = child.wait().map(|s| s.exit_code()).unwrap_or(1);
            terms.lock().unwrap().remove(&tid);
            let _ = out.send(Msg::Notification { method: "_v9/terminal/exit".into(), params: json!({"terminalId": tid, "code": code}) }.to_line());
        });
        Ok(id)
    }

    pub fn input(&self, id: &str, data: &[u8]) {
        if let Some(t) = self.terms.lock().unwrap().get_mut(id) {
            let _ = t.writer.write_all(data).and_then(|_| t.writer.flush());
        }
    }

    pub fn resize(&self, id: &str, cols: u64, rows: u64) {
        if let Some(t) = self.terms.lock().unwrap().get(id) {
            let _ = t.master.resize(Self::size(cols, rows));
        }
    }

    pub fn close(&self, id: &str) {
        let removed = self.terms.lock().unwrap().remove(id);
        if let Some(mut t) = removed {
            let _ = t.killer.kill();
        }
    }

    /// Handles one `_v9/terminal/*` message. `cwd` is the session's directory. Returns the
    /// reply for requests, `None` for notifications.
    pub fn handle(&self, method: &str, params: &Value, cwd: Option<&str>, is_request: bool) -> Option<Result<Value, RpcError>> {
        let tid = params["terminalId"].as_str().unwrap_or("");
        let num = |k: &str, d: u64| params[k].as_u64().unwrap_or(d);
        let result = match method {
            "_v9/terminal/open" => match cwd {
                None => Err(RpcError::new(-32602, "unknown session")),
                Some(cwd) => self.open(cwd, num("cols", 80), num("rows", 24)).map(|id| json!({"terminalId": id})).map_err(RpcError::internal),
            },
            "_v9/terminal/input" => {
                if let Ok(bytes) = B64.decode(params["data"].as_str().unwrap_or("")) {
                    self.input(tid, &bytes);
                }
                Ok(json!({}))
            }
            "_v9/terminal/resize" => {
                self.resize(tid, num("cols", 80), num("rows", 24));
                Ok(json!({}))
            }
            "_v9/terminal/close" => {
                self.close(tid);
                Ok(json!({}))
            }
            other => Err(RpcError::method_not_found(other)),
        };
        is_request.then_some(result)
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        for (_, mut t) in self.terms.lock().unwrap().drain() {
            let _ = t.killer.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_until(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>, want: &str) -> (String, Option<i64>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let (mut text, mut code) = (String::new(), None);
        while std::time::Instant::now() < deadline {
            let Ok(line) = rx.try_recv() else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            let v: Value = serde_json::from_str(&line).unwrap();
            match v["method"].as_str() {
                Some("_v9/terminal/output") => text.push_str(&String::from_utf8_lossy(&B64.decode(v["params"]["data"].as_str().unwrap()).unwrap())),
                Some("_v9/terminal/exit") => code = v["params"]["code"].as_i64(),
                _ => {}
            }
            if (!want.is_empty() && text.contains(want)) || code.is_some() {
                break;
            }
        }
        (text, code)
    }

    #[test]
    fn a_shell_runs_in_the_session_directory_and_exits_with_its_code() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let terms = Terminals::new(tx, Some("/bin/sh".into()));
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let id = terms.open(dir.to_str().unwrap(), 100, 30).unwrap();
        terms.input(&id, b"echo marker-$((6*7)); pwd; stty size\n");
        let (text, _) = collect_until(&mut rx, "30 100");
        assert!(text.contains("marker-42"), "{text}");
        assert!(text.contains(dir.to_str().unwrap()), "{text}");
        assert!(text.contains("30 100"), "{text}");
        terms.resize(&id, 50, 10);
        terms.input(&id, b"stty size; exit 3\n");
        let (text, code) = collect_until(&mut rx, "");
        assert!(text.contains("10 50"), "{text}");
        assert_eq!(code, Some(3));
    }

    #[test]
    fn closing_kills_the_shell() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let terms = Terminals::new(tx, Some("/bin/sh".into()));
        let id = terms.open("/", 80, 24).unwrap();
        terms.close(&id);
        let (_, code) = collect_until(&mut rx, "");
        assert!(code.is_some(), "an exit notification follows the kill");
    }

    #[test]
    fn handle_distinguishes_requests_from_notifications() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let terms = Terminals::new(tx, Some("/bin/sh".into()));
        assert!(terms.handle("_v9/terminal/input", &json!({"terminalId": "x", "data": "aGk="}), None, false).is_none());
        let err = terms.handle("_v9/terminal/open", &json!({}), None, true).unwrap().unwrap_err();
        assert!(err.message.contains("unknown session"));
        assert!(terms.handle("_v9/terminal/nope", &json!({}), None, true).unwrap().is_err());
    }
}

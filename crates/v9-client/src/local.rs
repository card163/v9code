//! The workspace lives on this computer. The agent runs on the proxy's machine, so it reaches
//! the project through the client, over ACP's own client methods:
//!
//! - `fs/read_text_file`, `fs/write_text_file`: only inside the project folder.
//! - `terminal/create`, `terminal/output`, `terminal/wait_for_exit`, `terminal/kill`,
//!   `terminal/release`: commands the agent runs, started here, in the project folder.
//!
//! The panel terminal the user types into is a PTY here too, and checkpoints and diffs use the
//! git repository of the project folder (see `v9_core::git`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use v9_core::rpc::RpcError;

use crate::model::Event;
use crate::runtime::Emit;

/// Where a chat (a thread with no project) works: a folder of its own, so the agent still gets the
/// computer's tools (commands, terminals, app control) instead of none.
pub fn chat_dir() -> String {
    let dir = dirs::home_dir().unwrap_or_else(std::env::temp_dir).join(".v9").join("chat");
    let _ = std::fs::create_dir_all(&dir);
    dir.to_string_lossy().into_owned()
}

/// What an agent should know about this computer before it works on it: the system, the shell its
/// terminals start, the folders, and what the user has allowed it to use.
pub fn computer_info(cwd: &str, agent: Option<&str>) -> Value {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    let shell = if cfg!(windows) { std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()) } else { std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()) };
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    };
    json!({
        "os": os,
        "arch": std::env::consts::ARCH,
        "shell": shell,
        "home": home,
        "folder": cwd,
        "terminal": agent_terminal(),
        "app": agent_app(),
        "http": agent_http(),
        "ask_user": true,
        "document_plugins": cfg!(any(windows, target_os = "macos")),
        "mac_plugins": cfg!(target_os = "macos"),
        "spreadsheets": true,
        // the enabled skills: name and description, for the agent to ask for by name
        "skills": crate::skills::announcement(cwd, agent),
        // the CLI plugins the user registered, so the agent knows they exist and under which id
        "cli": registered_cli(),
    })
}

/// The registered CLI plugins as `{id, executable, enabled}`, for the agent's description of this computer.
fn registered_cli() -> Value {
    let Ok(text) = v9_core::cli::dispatch_agent(&["list".to_string()]) else { return json!([]) };
    let registry: Value = serde_json::from_str(&text).unwrap_or_default();
    let list: Vec<Value> = registry["plugins"].as_object().map(|plugins| {
        plugins.iter().map(|(id, p)| json!({"id": id, "executable": p["executable"], "enabled": p["enabled"].as_bool().unwrap_or(false)})).collect()
    }).unwrap_or_default();
    json!(list)
}

/// The project folder when there is one: an existing directory that is not the filesystem root.
pub fn workspace(cwd: &str) -> Option<PathBuf> {
    let p = Path::new(cwd);
    (p.is_dir() && p.parent().is_some()).then(|| p.to_path_buf())
}

/// Resolves `path` (absolute, as ACP requires) to a real location inside `root`, following
/// symlinks, so an agent cannot read or write outside the project folder. A file that does not
/// exist yet is resolved through its parent folder.
pub fn resolve_in(root: &Path, path: &str) -> Result<PathBuf, String> {
    let root = std::fs::canonicalize(root).map_err(|e| format!("project folder: {e}"))?;
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(format!("{path} is not an absolute path"));
    }
    if p.components().any(|c| c == Component::ParentDir) {
        return Err(format!("{path} contains .."));
    }
    let real = match std::fs::canonicalize(p) {
        Ok(r) => r,
        Err(_) => {
            let parent = p.parent().ok_or_else(|| format!("{path} has no parent folder"))?;
            let name = p.file_name().ok_or_else(|| format!("{path} has no file name"))?;
            std::fs::canonicalize(parent).map_err(|e| format!("{}: {e}", parent.display()))?.join(name)
        }
    };
    if real.starts_with(&root) {
        Ok(real)
    } else {
        Err(format!("{path} is outside the project folder"))
    }
}

fn invalid(msg: impl Into<String>) -> RpcError {
    RpcError::new(-32602, msg)
}

/// `fs/read_text_file`: `line` (1-based) and `limit` select a range of lines.
pub async fn read_text(root: Option<PathBuf>, params: Value) -> Result<Value, RpcError> {
    let root = root.ok_or_else(|| invalid("this thread has no project folder on the client"))?;
    let path = params["path"].as_str().ok_or_else(|| invalid("path is required"))?.to_string();
    let (line, limit) = (params["line"].as_u64(), params["limit"].as_u64());
    tokio::task::spawn_blocking(move || {
        let real = resolve_in(&root, &path).map_err(invalid)?;
        let text = std::fs::read_to_string(&real).map_err(|e| invalid(format!("{path}: {e}")))?;
        let content = match (line, limit) {
            (None, None) => text,
            _ => {
                let skip = line.unwrap_or(1).saturating_sub(1) as usize;
                let take = limit.map_or(usize::MAX, |l| l as usize);
                text.split_inclusive('\n').skip(skip).take(take).collect()
            }
        };
        Ok(json!({"content": content}))
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
}

/// `fs/write_text_file`: creates missing parent folders inside the project.
pub async fn write_text(root: Option<PathBuf>, params: Value) -> Result<Value, RpcError> {
    let root = root.ok_or_else(|| invalid("this thread has no project folder on the client"))?;
    let path = params["path"].as_str().ok_or_else(|| invalid("path is required"))?.to_string();
    let content = params["content"].as_str().ok_or_else(|| invalid("content is required"))?.to_string();
    tokio::task::spawn_blocking(move || {
        // make the folders first (only when the target is inside the project), then resolve for real
        let target = Path::new(&path);
        if let Some(parent) = target.parent() {
            if !parent.exists() {
                let mut up = parent;
                while !up.exists() {
                    up = up.parent().ok_or_else(|| invalid(format!("{path} has no existing parent")))?;
                }
                resolve_in(&root, &up.join("x").to_string_lossy()).map_err(invalid)?;
                std::fs::create_dir_all(parent).map_err(|e| invalid(format!("{}: {e}", parent.display())))?;
            }
        }
        let real = resolve_in(&root, &path).map_err(invalid)?;
        std::fs::write(&real, content).map_err(|e| invalid(format!("{path}: {e}")))?;
        Ok(json!({}))
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
}

// ------------------------------------------------------------------ terminals the agent runs

struct AgentTerm {
    output: Arc<Mutex<Vec<u8>>>,
    truncated: Arc<std::sync::atomic::AtomicBool>,
    exit: tokio::sync::watch::Receiver<Option<(Option<i32>, Option<String>)>>,
    kill: tokio::sync::mpsc::UnboundedSender<()>,
}

/// Commands an agent asked the client to run (`terminal/*`).
#[derive(Default)]
pub struct AgentTerms {
    terms: Mutex<HashMap<String, Arc<AgentTerm>>>,
    next: std::sync::atomic::AtomicU64,
}

impl AgentTerms {
    pub async fn handle(&self, method: &str, params: &Value, root: Option<&Path>) -> Result<Value, RpcError> {
        let id = params["terminalId"].as_str().unwrap_or("").to_string();
        let get = || self.terms.lock().unwrap().get(&id).cloned().ok_or_else(|| invalid(format!("no terminal {id}")));
        match method {
            "terminal/create" => {
                let root = root.ok_or_else(|| invalid("this thread has no project folder on the client"))?;
                self.create(params, root)
            }
            "terminal/output" => {
                let t = get()?;
                let bytes = t.output.lock().unwrap().clone();
                let exit = t.exit.borrow().clone();
                Ok(json!({
                    "output": String::from_utf8_lossy(&bytes),
                    "truncated": t.truncated.load(std::sync::atomic::Ordering::Relaxed),
                    "exitStatus": exit.map(|(code, signal)| json!({"exitCode": code, "signal": signal})),
                }))
            }
            "terminal/wait_for_exit" => {
                let t = get()?;
                let mut rx = t.exit.clone();
                let done = rx.wait_for(|s| s.is_some()).await.map_err(|e| RpcError::internal(e.to_string()))?.clone();
                let (code, signal) = done.unwrap_or((None, None));
                Ok(json!({"exitCode": code, "signal": signal}))
            }
            "terminal/kill" => {
                let _ = get()?.kill.send(());
                Ok(json!({}))
            }
            "terminal/release" => {
                if let Some(t) = self.terms.lock().unwrap().remove(&id) {
                    let _ = t.kill.send(());
                }
                Ok(json!({}))
            }
            other => Err(RpcError::method_not_found(other)),
        }
    }

    fn create(&self, params: &Value, root: &Path) -> Result<Value, RpcError> {
        let command = params["command"].as_str().ok_or_else(|| invalid("command is required"))?;
        let args: Vec<String> = params["args"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        // a requested folder must be inside the project; none means the project folder itself
        let cwd = match params["cwd"].as_str() {
            Some(c) => resolve_in(root, c).map_err(invalid)?,
            None => root.to_path_buf(),
        };
        let limit = params["outputByteLimit"].as_u64().unwrap_or(1 << 20) as usize;
        let mut cmd = tokio::process::Command::new(command);
        cmd.args(&args).current_dir(&cwd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        for e in params["env"].as_array().into_iter().flatten() {
            if let (Some(k), Some(v)) = (e["name"].as_str(), e["value"].as_str()) {
                cmd.env(k, v);
            }
        }
    // no console window flashing up for a child of a GUI app
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // its own process group, so killing the command also ends what it started
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| invalid(format!("cannot run {command}: {e}")))?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let truncated = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (exit_tx, exit) = tokio::sync::watch::channel(None);
        let (kill, mut kill_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut readers = Vec::new();
        let mut streams: Vec<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = Vec::new();
        if let Some(o) = child.stdout.take() {
            streams.push(Box::new(o));
        }
        if let Some(e) = child.stderr.take() {
            streams.push(Box::new(e));
        }
        for stream in streams {
            let (output, truncated) = (output.clone(), truncated.clone());
            readers.push(tokio::spawn(async move {
                let mut stream = stream;
                let mut buf = [0u8; 8192];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut out = output.lock().unwrap();
                    out.extend_from_slice(&buf[..n]);
                    if out.len() > limit {
                        // keep the end, as the spec asks; cut on a character boundary
                        let mut cut = out.len() - limit;
                        while cut < out.len() && (out[cut] & 0xC0) == 0x80 {
                            cut += 1;
                        }
                        out.drain(..cut);
                        truncated.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }));
        }
        tokio::spawn(async move {
            let status = tokio::select! {
                s = child.wait() => s,
                _ = kill_rx.recv() => {
                    #[cfg(unix)]
                    if let Some(pid) = child.id() {
                        let _ = tokio::process::Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).status().await;
                    }
                    let _ = child.kill().await;
                    child.wait().await
                }
            };
            // output still in the pipes is read, but a stray process holding them open cannot hold us up
            for r in readers {
                let _ = tokio::time::timeout(std::time::Duration::from_millis(500), r).await;
            }
            let result = match status {
                Ok(s) => (s.code(), signal_name(&s)),
                Err(_) => (None, None),
            };
            let _ = exit_tx.send(Some(result));
        });
        let id = format!("a{}", self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        self.terms.lock().unwrap().insert(id.clone(), Arc::new(AgentTerm { output, truncated, exit, kill }));
        Ok(json!({"terminalId": id}))
    }
}

#[cfg(unix)]
fn signal_name(s: &std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    s.signal().map(|n| format!("SIG{n}"))
}

#[cfg(not(unix))]
fn signal_name(_: &std::process::ExitStatus) -> Option<String> {
    None
}

// ------------------------------------------------------------------ the shell in the panel

/// The folder a shell starts in: the project folder without Windows' `\\?\` prefix, or the home
/// folder when it is gone.
fn start_dir(cwd: &Path) -> PathBuf {
    let text = cwd.to_string_lossy();
    let plain = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
    if plain.is_dir() {
        plain
    } else {
        dirs::home_dir().unwrap_or(plain)
    }
}

/// Shells to try, best first. `V9_SHELL` overrides; on Unix `$SHELL` then `/bin/sh`; on Windows
/// PowerShell 7, Windows PowerShell, then cmd.exe, because there is no `/bin/sh` there.
fn shell_candidates() -> Vec<(std::ffi::OsString, Vec<String>)> {
    let mut v: Vec<(std::ffi::OsString, Vec<String>)> = Vec::new();
    if let Some(s) = std::env::var_os("V9_SHELL").filter(|s| !s.is_empty()) {
        v.push((s, vec![]));
    }
    #[cfg(windows)]
    {
        let on_path = |name: &str| std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()));
        if let Some(p) = on_path("pwsh.exe") {
            v.push((p.into_os_string(), vec!["-NoLogo".into()]));
        }
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let ps = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        if ps.is_file() {
            v.push((ps.into_os_string(), vec!["-NoLogo".into()]));
        }
        v.push((std::env::var_os("COMSPEC").filter(|s| !s.is_empty()).unwrap_or_else(|| root.join(r"System32\cmd.exe").into_os_string()), vec![]));
    }
    #[cfg(not(windows))]
    {
        // a login shell reads the profile files, so PATH and the user's variables are there even
        // when the app was started from the Dock/Finder with a bare environment
        if let Some(s) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
            let mut args = vec!["-l".to_string()];
            if Path::new(&s).file_name().is_some_and(|n| n == "zsh") {
                // no padding line before each prompt: the panel lays old output out again at a new width
                // (tab switch, resize) and that line would wrap into a blank row
                args.extend(["+o".into(), "PROMPT_SP".into()]);
            }
            v.push((s, args));
        }
        #[cfg(target_os = "macos")]
        v.push(("/bin/zsh".into(), vec!["-l".into(), "+o".into(), "PROMPT_SP".into()]));
        v.push(("/bin/sh".into(), vec![]));
    }
    v
}

struct Term {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// What the screen shows, kept here as well so an agent can read it without the window.
    screen: Arc<Mutex<vt100::Parser>>,
    /// Whether its output goes to the window's terminal panel. An agent's own terminals run unseen until it shows one.
    visible: Arc<std::sync::atomic::AtomicBool>,
}

/// Whether agents may read and type into the terminal panel (Settings; off by default).
static AGENT_TERMINAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_agent_terminal(on: bool) {
    AGENT_TERMINAL.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The shell in front in each thread's terminal panel (`None`: the panel is not showing a terminal),
/// kept by the window so an agent knows which terminal the user is looking at.
static PANEL_FRONT: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);

pub fn set_panel_front(thread: &str, id: Option<String>) {
    let mut m = PANEL_FRONT.lock().unwrap();
    let m = m.get_or_insert_with(HashMap::new);
    if m.get(thread) != Some(&id) {
        m.insert(thread.to_string(), id);
    }
}

pub fn panel_front(thread: &str) -> Option<String> {
    PANEL_FRONT.lock().unwrap().as_ref()?.get(thread)?.clone()
}

/// Whether agents may operate the app's window (Settings; off by default).
static AGENT_APP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_agent_app(on: bool) {
    AGENT_APP.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn agent_app() -> bool {
    AGENT_APP.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether agents may make network requests from this computer (Settings; off by default).
static AGENT_HTTP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_agent_http(on: bool) {
    AGENT_HTTP.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn agent_http() -> bool {
    AGENT_HTTP.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the agent's browser is a visible Chrome window (Settings; on by default).
static BROWSER_VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_browser_visible(on: bool) {
    BROWSER_VISIBLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn browser_visible() -> bool {
    BROWSER_VISIBLE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn agent_terminal() -> bool {
    AGENT_TERMINAL.load(std::sync::atomic::Ordering::Relaxed)
}

fn grid(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n.max(1)).unwrap()
}

/// Each thread's shells. They belong to the thread, not to the agent session working in it, so
/// switching agents or reconnecting does not close a terminal the user has logged in to.
static THREAD_SHELLS: Mutex<Option<HashMap<String, Arc<Shells>>>> = Mutex::new(None);

pub fn shells_for(thread: &str) -> Arc<Shells> {
    THREAD_SHELLS.lock().unwrap().get_or_insert_with(HashMap::new).entry(thread.to_string()).or_default().clone()
}

/// The thread is gone: its shells close with it.
pub fn drop_shells(thread: &str) {
    if let Some(m) = THREAD_SHELLS.lock().unwrap().as_mut() {
        m.remove(thread);
    }
}

/// Shells the user types into, as PTYs on this computer. They die with their thread.
#[derive(Default)]
pub struct Shells {
    terms: Arc<Mutex<HashMap<String, Term>>>,
    next: std::sync::atomic::AtomicU64,
}

impl Shells {
    fn size(cols: u16, rows: u16) -> PtySize {
        PtySize { rows: rows.clamp(1, 200), cols: cols.clamp(1, 500), pixel_width: 0, pixel_height: 0 }
    }

    /// Starts the user's shell in `cwd` and reports its output and exit as events of `thread`.
    pub(crate) fn open(&self, thread: &str, cwd: &Path, cols: u16, rows: u16, emit: Emit) -> Result<String, String> {
        self.open_with(thread, cwd, cols, rows, emit, true)
    }

    /// A shell for an agent: it works unseen, and shows in the panel only when asked to.
    pub(crate) fn open_hidden(&self, thread: &str, cwd: &Path, cols: u16, rows: u16, emit: Emit) -> Result<String, String> {
        self.open_with(thread, cwd, cols, rows, emit, false)
    }

    fn open_with(&self, thread: &str, cwd: &Path, cols: u16, rows: u16, emit: Emit, visible: bool) -> Result<String, String> {
        let pair = native_pty_system().openpty(Self::size(cols, rows)).map_err(|e| format!("cannot open a terminal: {e}"))?;
        let cwd = start_dir(cwd);
        let mut last = String::from("no shell found");
        let mut spawned = None;
        for (shell, args) in shell_candidates() {
            let mut cmd = CommandBuilder::new(&shell);
            cmd.args(&args);
            cmd.cwd(&cwd);
            if !cfg!(windows) {
                cmd.env("TERM", "xterm-256color");
            }
            cmd.env("COLORTERM", "truecolor");
            cmd.env("V9_TERMINAL", "1");
            // zsh marks a missing final newline with an inverse '%'; when the panel resizes the PTY
            // right after start, that mark ends up stranded at the top. A user's own setting still wins.
            #[cfg(not(windows))]
            cmd.env("PROMPT_EOL_MARK", "");
            // an app started from the Dock has no LANG: the shell would then print non-ASCII as '?'
            #[cfg(not(windows))]
            {
                let utf8 = |k: &str| std::env::var(k).map(|v| v.to_ascii_lowercase().replace('-', "").contains("utf8")).unwrap_or(false);
                let set = |k: &str| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false);
                if !(utf8("LC_ALL") || (!set("LC_ALL") && (utf8("LC_CTYPE") || (!set("LC_CTYPE") && utf8("LANG"))))) {
                    cmd.env_remove("LC_ALL");
                    cmd.env("LANG", "en_US.UTF-8");
                    cmd.env("LC_CTYPE", "en_US.UTF-8");
                }
            }
            match pair.slave.spawn_command(cmd) {
                Ok(c) => {
                    spawned = Some(c);
                    break;
                }
                Err(e) => last = format!("cannot start {}: {e}", shell.to_string_lossy()),
            }
        }
        let mut child = spawned.ok_or(last)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let id = format!("t{}", self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        let killer = child.clone_killer();
        let shown = Arc::new(std::sync::atomic::AtomicBool::new(visible));
        let size = Self::size(cols, rows);
        let screen = Arc::new(Mutex::new(vt100::Parser::new(grid(size.rows), grid(size.cols), 1000)));
        self.terms.lock().unwrap().insert(id.clone(), Term { master: pair.master, writer, killer, screen: screen.clone(), visible: shown.clone() });
        let (tid, thread, terms) = (id.clone(), thread.to_string(), self.terms.clone());
        let shown_in_reader = shown.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            // Windows ConPTY asks "where is the cursor?" (ESC[6n) on start and withholds the shell's
            // output until it is answered, so answer for the screen: the model has no reply channel.
            let mut tail: Vec<u8> = Vec::new();
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                let asked = tail.windows(4).any(|w| w == b"\x1b[6n");
                let keep = tail.len().saturating_sub(3);
                tail.drain(..keep);
                if asked {
                    if let Some(t) = terms.lock().unwrap().get_mut(&tid) {
                        let _ = t.writer.write_all(b"\x1b[1;1R").and_then(|_| t.writer.flush());
                    }
                }
                // the screen stays locked until the output is sent, so showing the shell never doubles a chunk
                let mut guard = screen.lock().unwrap();
                guard.process(&buf[..n]);
                if shown_in_reader.load(std::sync::atomic::Ordering::Relaxed) {
                    emit.event(Event::TermOutput { thread: thread.clone(), id: tid.clone(), data: buf[..n].to_vec() });
                }
                drop(guard);
            }
            let code = child.wait().map(|s| s.exit_code() as i64).unwrap_or(1);
            terms.lock().unwrap().remove(&tid);
            if shown_in_reader.load(std::sync::atomic::Ordering::Relaxed) {
                emit.event(Event::TermExit { thread, id: tid, code });
            }
        });
        Ok(id)
    }

    pub fn input(&self, id: &str, data: &[u8]) {
        if let Some(t) = self.terms.lock().unwrap().get_mut(id) {
            let _ = t.writer.write_all(data).and_then(|_| t.writer.flush());
        }
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) {
        if let Some(t) = self.terms.lock().unwrap().get(id) {
            let size = Self::size(cols, rows);
            let _ = t.master.resize(size);
            t.screen.lock().unwrap().set_size(grid(size.rows), grid(size.cols));
        }
    }

    /// Closes the shells nobody sees: the ones an earlier agent session started for itself. A new
    /// session does not know them, and the user cannot reach them.
    pub fn close_hidden(&self) {
        let hidden: Vec<String> = self.terms.lock().unwrap().iter().filter(|(_, t)| !t.visible.load(std::sync::atomic::Ordering::Relaxed)).map(|(k, _)| k.clone()).collect();
        for id in hidden {
            self.close(&id);
        }
    }

    /// Whether the shell's output goes to the panel.
    pub fn is_visible(&self, id: &str) -> bool {
        self.terms.lock().unwrap().get(id).is_some_and(|t| t.visible.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// The running shells, oldest first.
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.terms.lock().unwrap().keys().cloned().collect();
        ids.sort_by_key(|k| k[1..].parse::<u64>().unwrap_or(0));
        ids
    }

    /// Whether the shell is still running.
    pub fn alive(&self, id: &str) -> bool {
        self.terms.lock().unwrap().contains_key(id)
    }

    /// Starts or stops sending the shell's output to the panel. Returns what the screen shows now, as
    /// bytes that draw it again, with its size, so a panel that has never seen the shell can catch up.
    pub fn set_visible(&self, id: &str, on: bool) -> Option<(Vec<u8>, u16, u16, bool)> {
        let terms = self.terms.lock().unwrap();
        let t = terms.get(id)?;
        let screen = t.screen.lock().unwrap();
        let (rows, cols) = screen.screen().size();
        let snapshot = screen.screen().state_formatted().into_bytes();
        let was = t.visible.swap(on, std::sync::atomic::Ordering::Relaxed);
        Some((snapshot, rows.get(), cols.get(), was))
    }

    /// The text on the screen with trailing blank lines cut, and the cursor's (row, column).
    pub fn read(&self, id: &str) -> Option<(String, (u16, u16))> {
        let terms = self.terms.lock().unwrap();
        let screen = terms.get(id)?.screen.lock().unwrap();
        let text = screen.screen().contents();
        Some((text.trim_end().to_string(), screen.screen().cursor_position()))
    }

    pub fn close(&self, id: &str) {
        let removed = self.terms.lock().unwrap().remove(id);
        if let Some(mut t) = removed {
            let _ = t.killer.kill();
        }
    }
}

impl Drop for Shells {
    fn drop(&mut self) {
        for (_, mut t) in self.terms.lock().unwrap().drain() {
            let _ = t.killer.kill();
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("v9-local-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    #[test]
    fn paths_stay_inside_the_project() {
        let root = dir("paths");
        std::fs::write(root.join("a.txt"), "x").unwrap();
        let outside = dir("paths-outside");
        std::fs::write(outside.join("secret.txt"), "s").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let s = |p: &Path| p.to_string_lossy().to_string();
        assert!(resolve_in(&root, &s(&root.join("a.txt"))).is_ok());
        assert!(resolve_in(&root, &s(&root.join("new/deep.txt"))).is_err(), "the parent folder must exist");
        assert!(resolve_in(&root, &s(&root.join("new.txt"))).is_ok(), "a file that does not exist yet");
        assert!(resolve_in(&root, &s(&outside.join("secret.txt"))).is_err());
        assert!(resolve_in(&root, &s(&root.join("../x"))).is_err());
        #[cfg(unix)]
        assert!(resolve_in(&root, &s(&root.join("link/secret.txt"))).is_err(), "a symlink out of the project");
        assert!(resolve_in(&root, "relative.txt").is_err());
        assert!(workspace(&s(&root)).is_some() && workspace("/").is_none() && workspace("/no/such/dir").is_none());
    }

    #[tokio::test]
    async fn reads_ranges_and_writes_inside_only() {
        let root = dir("fs");
        let file = root.join("f.txt");
        std::fs::write(&file, "one\ntwo\nthree\nfour\n").unwrap();
        let p = |x: &Path| x.to_string_lossy().to_string();
        let r = read_text(Some(root.clone()), json!({"path": p(&file), "line": 2, "limit": 2})).await.unwrap();
        assert_eq!(r["content"], "two\nthree\n");
        let all = read_text(Some(root.clone()), json!({"path": p(&file)})).await.unwrap();
        assert_eq!(all["content"], "one\ntwo\nthree\nfour\n");
        write_text(Some(root.clone()), json!({"path": p(&root.join("sub/dir/n.txt")), "content": "hi"})).await.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("sub/dir/n.txt")).unwrap(), "hi");
        let outside = std::env::temp_dir().join("v9-local-written-outside.txt");
        let _ = std::fs::remove_file(&outside);
        assert!(write_text(Some(root.clone()), json!({"path": p(&outside), "content": "no"})).await.is_err());
        assert!(!outside.exists());
        assert!(read_text(None, json!({"path": p(&file)})).await.is_err(), "no project, no access");
    }

    #[tokio::test]
    async fn an_agent_can_run_a_command_and_read_its_output() {
        let root = dir("term");
        let terms = AgentTerms::default();
        let created = terms.handle("terminal/create", &json!({"command": "sh", "args": ["-c", "echo out; echo err >&2; pwd; exit 3"]}), Some(&root)).await.unwrap();
        let id = created["terminalId"].as_str().unwrap().to_string();
        let exit = terms.handle("terminal/wait_for_exit", &json!({"terminalId": id}), Some(&root)).await.unwrap();
        assert_eq!(exit["exitCode"], 3);
        let out = terms.handle("terminal/output", &json!({"terminalId": id}), Some(&root)).await.unwrap();
        let text = out["output"].as_str().unwrap();
        assert!(text.contains("out") && text.contains("err") && text.contains(root.to_str().unwrap()), "{text}");
        assert_eq!(out["exitStatus"]["exitCode"], 3);
        assert!(terms.handle("terminal/create", &json!({"command": "pwd", "cwd": "/"}), Some(&root)).await.is_err(), "outside the project");
        assert!(terms.handle("terminal/create", &json!({"command": "pwd"}), None).await.is_err());
        // a long-running command can be killed
        let c = terms.handle("terminal/create", &json!({"command": "sleep", "args": ["30"]}), Some(&root)).await.unwrap();
        let sid = c["terminalId"].as_str().unwrap().to_string();
        terms.handle("terminal/kill", &json!({"terminalId": sid}), Some(&root)).await.unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), terms.handle("terminal/wait_for_exit", &json!({"terminalId": sid}), Some(&root))).await;
        assert!(ended.is_ok(), "kill ends the command");
        terms.handle("terminal/release", &json!({"terminalId": id}), Some(&root)).await.unwrap();
        assert!(terms.handle("terminal/output", &json!({"terminalId": id}), Some(&root)).await.is_err());
    }
}

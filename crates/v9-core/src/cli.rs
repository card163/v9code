//! CLI plugin registry and interval scheduler. Commands are executed without a shell.
use crate::cli_policy::{classify, Access};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[derive(Default, Serialize, Deserialize)]
struct Store {
    plugins: BTreeMap<String, Plugin>,
    tasks: BTreeMap<String, Task>,
    /// Modifying commands an agent asked to run, and what the user answered.
    #[serde(default)]
    approvals: Vec<Approval>,
}
#[derive(Serialize, Deserialize, Clone)]
struct Approval {
    id: u64,
    plugin: String,
    args: Vec<String>,
    /// "write" or "danger"
    access: String,
    requested: u64,
    /// "pending", "approved" or "denied"
    status: String,
    decided: u64,
}
/// Who is asking: the user (desktop buttons, the v9-cli program) or an agent through the `cli` tool.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    User,
    Agent,
}
#[derive(Serialize, Deserialize)]
struct Plugin {
    executable: String,
    enabled: bool,
}
#[derive(Serialize, Deserialize)]
struct Task {
    plugin: String,
    args: Vec<String>,
    interval: u64,
    next: u64,
    paused: bool,
    last_exit: Option<i32>,
    /// The user allowed this unattended task to change things.
    #[serde(default)]
    allow_write: bool,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn err(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
fn execute(p: &Plugin, args: &[String]) -> io::Result<(i32, String)> {
    if !p.enabled {
        return Err(err("plugin disabled"));
    }
    let mut child = Command::new(&p.executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    fn drain(mut reader: impl std::io::Read + Send + 'static) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut buf = [0; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let keep = n.min(65536usize.saturating_sub(bytes.len()));
                bytes.extend_from_slice(&buf[..keep]);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    }
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((
                status.code().unwrap_or(-1),
                format!(
                    "{}{}",
                    stdout.join().unwrap_or_default(),
                    stderr.join().unwrap_or_default()
                ),
            ));
        }
        if start.elapsed() >= Duration::from_secs(300) {
            child.kill()?;
            child.wait()?;
            return Err(err("command timed out after 300 seconds"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn save(path: &PathBuf, store: &Store) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec_pretty(store)?)?;
    fs::rename(temp, path)
}
/// The commands of the user.
pub fn dispatch(args: &[String]) -> Result<String, Box<dyn std::error::Error>> {
    dispatch_as(Origin::User, args)
}
/// The commands of an agent: inside the permission fence. Modifying commands wait for the user's approval, and
/// what decides who may run what (register, enable, approve, authorize ...) is the user's alone.
pub fn dispatch_agent(args: &[String]) -> Result<String, Box<dyn std::error::Error>> {
    dispatch_as(Origin::Agent, args)
}
/// Takes the grant for exactly this command, or says why not (and leaves a request for the user).
fn gate(store: &mut Store, plugin: &str, args: &[String], access: Access) -> Result<(), String> {
    let t = now();
    store.approvals.retain(|a| t.saturating_sub(if a.status == "pending" { a.requested } else { a.decided }) < 3600);
    let same = |a: &Approval| a.plugin == plugin && a.args == args;
    if let Some(i) = store.approvals.iter().position(|a| same(a) && a.status == "approved" && t.saturating_sub(a.decided) <= access.grant_secs()) {
        store.approvals.remove(i);
        return Ok(());
    }
    if let Some(i) = store.approvals.iter().position(|a| same(a) && a.status == "denied") {
        store.approvals.remove(i);
        return Err("The user denied this command. Do not try again or get around it; tell the user what you could not do.".into());
    }
    if let Some(a) = store.approvals.iter().find(|a| same(a) && a.status == "pending") {
        return Err(format!("Still waiting for the user's authorization (request #{}). Do not repeat the command until they have approved it.", a.id));
    }
    let id = store.approvals.iter().map(|a| a.id).max().unwrap_or(0) + 1;
    store.approvals.push(Approval { id, plugin: plugin.into(), args: args.to_vec(), access: access.name().into(), requested: t, status: "pending".into(), decided: 0 });
    Err(format!("Authorization required: this command changes things ({}). Request #{id} was made and the user is told in V9 Code. Do not run it any other way. Once they approve, run exactly the same command again (the approval is for one run, valid {} minutes).", access.name(), access.grant_secs() / 60))
}
fn dispatch_as(origin: Origin, args: &[String]) -> Result<String, Box<dyn std::error::Error>> {
    let mut output = String::new();
    if origin == Origin::Agent && matches!(args.first().map(String::as_str), Some("register" | "enable" | "disable" | "remove" | "approve" | "deny" | "authorize")) {
        return Err(err("this is for the user to do in V9 Code: it decides what may run and what is allowed").into());
    }
    if args.is_empty() || args[0] == "help" {
        output = String::from(
            "v9-cli approve <id> | deny <id> (modifying commands an agent asked for) | authorize <task> [off] (let an unattended task change things)\nv9-cli register <id> <executable>\nv9-cli list | enable <id> | disable <id> | remove <id>\nv9-cli run <id> [args...]\nv9-cli schedule <task> <plugin> <interval-seconds> [args...]\nv9-cli pause <task> | resume <task> | unschedule <task>\nv9-cli tick  (execute due tasks once; invoke periodically)\nV9_CLI_CONFIG overrides ~/.v9/cli.json; each command has a 300s timeout."
        );

        return Ok(output);
    }
    let path = env::var_os("V9_CLI_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".v9/cli.json")
        });
    // A single writer prevents scheduler/management processes from losing updates.
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = path.with_extension("lock");
    let _guard = fs::OpenOptions::new().write(true).create_new(true).open(&lock).map_err(|_| err("registry busy; retry later (remove stale .lock only after confirming no process is running)"))?;
    struct Lock(PathBuf);
    impl Drop for Lock {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _lock = Lock(lock);
    let mut store: Store = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Store::default(),
        Err(e) => return Err(e.into()),
    };
    let a = |i: usize| {
        args.get(i)
            .ok_or_else(|| err("missing argument; run v9-cli help"))
    };
    match args.first().map(String::as_str).unwrap_or("help") {
        "list" => output = serde_json::to_string_pretty(&store)?,
        "register" => {
            let id = a(1)?.clone();
            let executable = a(2)?.clone();
            if store.plugins.contains_key(&id) {
                return Err(err("plugin already exists").into());
            }
            store.plugins.insert(
                id,
                Plugin {
                    executable,
                    enabled: true,
                },
            );
        }
        "enable" | "disable" => {
            store
                .plugins
                .get_mut(a(1)?)
                .ok_or_else(|| err("unknown plugin"))?
                .enabled = args[0] == "enable";
        }
        "remove" => {
            let id = a(1)?;
            if store.tasks.values().any(|t| &t.plugin == id) {
                return Err(err("remove associated tasks first").into());
            }
            store
                .plugins
                .remove(id)
                .ok_or_else(|| err("unknown plugin"))?;
        }
        "run" => {
            let p = store
                .plugins
                .get(a(1)?)
                .ok_or_else(|| err("unknown plugin"))?;
            if origin == Origin::Agent {
                let access = classify(a(1)?, &p.executable, &args[2..]);
                if access != Access::Read {
                    if let Err(msg) = gate(&mut store, a(1)?, &args[2..], access) {
                        save(&path, &store)?;
                        return Err(err(&msg).into());
                    }
                    save(&path, &store)?;
                }
            }
            let p = store.plugins.get(a(1)?).ok_or_else(|| err("unknown plugin"))?;
            let (code, text) = execute(p, &args[2..])?;
            output = text;
            if code != 0 {
                return Err(err(&format!("command exited with {code}: {output}")).into());
            }
        }
        "schedule" => {
            let id = a(1)?.clone();
            let plugin = a(2)?.clone();
            if !store.plugins.contains_key(&plugin) {
                return Err(err("unknown plugin").into());
            }
            let interval: u64 = a(3)?.parse()?;
            if interval == 0 || store.tasks.contains_key(&id) {
                return Err(err("interval must be positive and task id unique").into());
            }
            store.tasks.insert(
                id,
                Task {
                    plugin,
                    args: args[4..].to_vec(),
                    interval,
                    next: now().saturating_add(interval),
                    paused: false,
                    last_exit: None,
                    allow_write: false,
                },
            );
        }
        "pause" | "resume" => {
            let task = store
                .tasks
                .get_mut(a(1)?)
                .ok_or_else(|| err("unknown task"))?;
            task.paused = args[0] == "pause";
            if !task.paused {
                task.next = now().saturating_add(task.interval);
            }
        }
        "unschedule" => {
            store
                .tasks
                .remove(a(1)?)
                .ok_or_else(|| err("unknown task"))?;
        }
        "approve" | "deny" => {
            let id: u64 = a(1)?.parse()?;
            let item = store.approvals.iter_mut().find(|x| x.id == id && x.status == "pending").ok_or_else(|| err("no such pending request"))?;
            item.status = if args[0] == "approve" { "approved" } else { "denied" }.into();
            item.decided = now();
        }
        "authorize" => {
            let task = store.tasks.get_mut(a(1)?).ok_or_else(|| err("unknown task"))?;
            task.allow_write = args.get(2).map(String::as_str) != Some("off");
        }
        "tick" => {
            for (id, task) in &mut store.tasks {
                if task.paused || task.next > now() {
                    continue;
                }
                let Some(p) = store.plugins.get(&task.plugin).filter(|p| p.enabled) else {
                    continue;
                };
                if !task.allow_write && classify(&task.plugin, &p.executable, &task.args) != Access::Read {
                    // the fence: an unattended task changes nothing the user has not allowed
                    output.push_str(&format!("{id}: blocked, it changes things and the user has not authorized the task\n"));
                    task.last_exit = Some(-2);
                    task.next = now().saturating_add(task.interval);
                    continue;
                }
                task.last_exit = Some(match execute(p, &task.args) {
                    Ok((code, text)) => {
                        output.push_str(&format!("{id}: exit {code}\n{text}\n"));
                        code
                    }
                    Err(e) => {
                        eprintln!("{id}: {e}");
                        -1
                    }
                });
                task.next = now().saturating_add(task.interval);
            }
        }
        "help" => unreachable!(),
        _ => return Err(err("unknown command").into()),
    }
    if !matches!(args.first().map(String::as_str), Some("list")) && !(args.first().map(String::as_str) == Some("run")) {
        save(&path, &store)?;
    }
    Ok(output)
}

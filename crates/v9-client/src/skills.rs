//! Skills: folders with a `SKILL.md` that tell an agent how to do one kind of task.
//!
//! The agents of V9 run on the proxy's machine, which cannot read this computer's folders, so the skills stay here:
//! the enabled ones are announced to the agent when its session opens (name and description), and the agent asks
//! for one by name through the proxy's `skill` tool, which this module answers (`tool_call`): the text of its
//! `SKILL.md`, then the files that go with it. Scripts of a skill run through the agent's usual `run_command`.
//!
//! Where skills are looked for: the project's own `.claude/skills`, `.agents/skills` and `.codex/skills`; the ones
//! added through V9 (`~/.v9/skills`); the user's (`~/.agents/skills`, `~/.claude/skills`, `~/.codex/skills`); and
//! Codex's system skills (`~/.codex/skills/.system`).
//!
//! A skill is written for the agent whose folder it lives in: what is in `.claude/skills` is for Claude, what is in
//! `.codex/skills` for Codex, and what is in `.agents/skills` (or added through V9) for every agent. An agent is only
//! told about, and only given, the skills that are for it; the user can change who a skill is for.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

/// Where a skill comes from. The order is the order of the list, and of precedence when two skills share a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// In the project folder of the thread.
    Project,
    /// Added through V9 (`~/.v9/skills`): the only ones V9 deletes.
    Added,
    /// The user's own, in the folders of the agents on this computer.
    Personal,
    /// Shipped with Codex. Off until the user turns them on: they lean on tools of Codex itself.
    System,
}

/// The agents whose skills differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    /// The agent behind a connection's agent name (`Claude`, `Codex`, `ChatGPT` …); `None` for any other.
    pub fn of(name: &str) -> Option<Agent> {
        let n = name.to_lowercase();
        if n.contains("claude") || n.contains("anthropic") {
            Some(Agent::Claude)
        } else if ["codex", "chatgpt", "openai", "gpt"].iter().any(|k| n.contains(k)) {
            Some(Agent::Codex)
        } else {
            None
        }
    }
}

/// Who a skill is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    All,
    Claude,
    Codex,
}

impl Audience {
    /// What is kept in the state file.
    pub fn code(self) -> &'static str {
        match self {
            Audience::All => "all",
            Audience::Claude => "claude",
            Audience::Codex => "codex",
        }
    }

    pub fn from_code(code: &str) -> Option<Audience> {
        Some(match code {
            "all" => Audience::All,
            "claude" => Audience::Claude,
            "codex" => Audience::Codex,
            _ => return None,
        })
    }

    /// Whether a skill for this audience is for `agent` (an agent that is neither Claude nor Codex gets only what is for all).
    pub fn includes(self, agent: Option<Agent>) -> bool {
        match self {
            Audience::All => true,
            Audience::Claude => agent == Some(Agent::Claude),
            Audience::Codex => agent == Some(Agent::Codex),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    /// The real path of its folder: what the enabled state is kept under.
    pub id: String,
    pub name: String,
    /// One line.
    pub description: String,
    pub dir: PathBuf,
    pub scope: Scope,
    /// Who it is for, by where it lives (the user may have changed that: see `audience_of`).
    pub audience: Audience,
}

/// What an agent is told at most: skills, and characters of each description.
const MAX_ANNOUNCED: usize = 60;
const MAX_DESCRIPTION: usize = 300;
/// The biggest `SKILL.md` or bundled file handed to an agent.
const MAX_READ: u64 = 256 * 1024;

// ---------------------------------------------------------------------------------------- reading SKILL.md

/// The top-level `key: value` pairs of a front matter block, and the text after it. Reads plain, 'single' and
/// "double" quoted values, `|` and `>` blocks and values that go on in indented lines; nested maps are skipped.
pub fn front_matter(text: &str) -> (HashMap<String, String>, &str) {
    let mut fields = HashMap::new();
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text.strip_prefix("---").and_then(|r| r.strip_prefix('\n').or_else(|| r.strip_prefix("\r\n"))) else { return (fields, text) };
    // the closing line
    let mut end = None;
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            end = Some((at, at + line.len()));
            break;
        }
        at += line.len();
    }
    let Some((block_end, body_start)) = end else { return (fields, text) };
    let lines: Vec<&str> = rest[..block_end].lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let Some((key, value)) = line.split_once(':') else { continue };
        if key.is_empty() || key.starts_with(char::is_whitespace) || key.starts_with('#') || key.contains(char::is_whitespace) {
            continue;
        }
        // the indented lines under the key
        let mut more: Vec<&str> = Vec::new();
        while i < lines.len() && (lines[i].starts_with(' ') || lines[i].starts_with('\t') || lines[i].trim().is_empty()) {
            more.push(lines[i].trim());
            i += 1;
        }
        let value = value.trim();
        let text = match value {
            "" => continue,
            v if v.starts_with('|') => more.join("\n").trim().to_string(),
            v if v.starts_with('>') => more.iter().filter(|l| !l.is_empty()).copied().collect::<Vec<_>>().join(" "),
            v => {
                let mut one = unquote(v);
                for l in more.iter().filter(|l| !l.is_empty()) {
                    one.push(' ');
                    one.push_str(&unquote(l));
                }
                one
            }
        };
        fields.insert(key.to_lowercase(), text);
    }
    (fields, &rest[body_start..])
}

fn unquote(v: &str) -> String {
    if let Some(inner) = v.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    if let Some(inner) = v.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return inner.replace("\\\"", "\"").replace("\\\\", "\\").replace("\\n", " ");
    }
    v.to_string()
}

/// One line of at most `max` characters: blanks collapsed, control characters gone.
fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max - 1).collect::<String>().trim_end())
    } else {
        flat
    }
}

fn skill_file(dir: &Path) -> Option<PathBuf> {
    ["SKILL.md", "skill.md", "Skill.md"].iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

/// Who the skills in a folder are for, going by the folder the skill really is in (`.claude/skills`, `.codex/skills`,
/// `.agents/skills`, `.v9/skills`); `None` when it is in none of them.
fn path_audience(real: &Path) -> Option<Audience> {
    let parts: Vec<_> = real.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.windows(2).find_map(|w| match (w[0].as_str(), w[1].as_str()) {
        (".claude", "skills") => Some(Audience::Claude),
        (".codex", "skills") => Some(Audience::Codex),
        (".agents", "skills") | (".v9", "skills") => Some(Audience::All),
        _ => None,
    })
}

/// The skill in `dir`, if it has a `SKILL.md`. `found_in` is who the folder it was found in is for: it counts when the
/// skill's real place says nothing (a link to a skill kept elsewhere).
fn read_skill(dir: &Path, scope: Scope, found_in: Audience) -> Option<Skill> {
    let file = skill_file(dir)?;
    let text = std::fs::read_to_string(&file).ok()?;
    let (fields, body) = front_matter(&text);
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    let name = fields.get("name").map(|n| one_line(n, 64)).filter(|n| !n.is_empty()).unwrap_or(folder);
    // no description in the front matter: the first line of words in the text
    let description = fields
        .get("description")
        .map(|d| one_line(d, MAX_DESCRIPTION))
        .filter(|d| !d.is_empty())
        .or_else(|| body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("```")).map(|l| one_line(l, MAX_DESCRIPTION)))
        .unwrap_or_default();
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let audience = path_audience(&real).unwrap_or(found_in);
    Some(Skill { id: real.to_string_lossy().into_owned(), name, description, dir: real, scope, audience })
}

// ---------------------------------------------------------------------------------------- finding skills

/// `~/.v9/skills`, where V9 puts the skills it adds.
pub fn added_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".v9/skills"))
}

/// The folders searched, with what a skill found in each is, and who it is for.
fn roots(project: Option<&Path>) -> Vec<(PathBuf, Scope, Audience)> {
    let mut out = Vec::new();
    if let Some(p) = project {
        out.push((p.join(".agents/skills"), Scope::Project, Audience::All));
        out.push((p.join(".claude/skills"), Scope::Project, Audience::Claude));
        out.push((p.join(".codex/skills"), Scope::Project, Audience::Codex));
    }
    if let Some(a) = added_dir() {
        out.push((a, Scope::Added, Audience::All));
    }
    if let Some(h) = dirs::home_dir() {
        out.push((h.join(".agents/skills"), Scope::Personal, Audience::All));
        out.push((h.join(".claude/skills"), Scope::Personal, Audience::Claude));
        out.push((h.join(".codex/skills"), Scope::Personal, Audience::Codex));
        out.push((h.join(".codex/skills/.system"), Scope::System, Audience::Codex));
    }
    out
}

/// Every skill in `roots`, by scope and then name. One folder counts once however many links lead to it. A name used
/// twice stays in the list; which of the two an agent gets is decided by `announced_from`.
pub fn scan_roots(roots: &[(PathBuf, Scope, Audience)]) -> Vec<Skill> {
    let mut found: Vec<Skill> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ordered = roots.to_vec();
    ordered.sort_by_key(|(_, scope, _)| *scope);
    for (root, scope, found_in) in ordered {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.')) && p.is_dir()).collect();
        dirs.sort();
        for dir in dirs {
            let Some(skill) = read_skill(&dir, scope, found_in) else { continue };
            if seen.insert(skill.id.clone()) {
                found.push(skill);
            }
        }
    }
    found.sort_by(|a, b| (a.scope, a.name.to_lowercase()).cmp(&(b.scope, b.name.to_lowercase())));
    found
}

/// The skills of this computer, and of the project when there is one.
pub fn scan(project: Option<&Path>) -> Vec<Skill> {
    scan_roots(&roots(project))
}

// ---------------------------------------------------------------------------------------- on and off

/// What the user switched on or off, by skill id. A skill not in the list is on, except Codex's system ones.
static CHOICES: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
/// Who the user said a skill is for (`Audience::code`), by skill id, where that is not what its place says.
static AUDIENCES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// The choices are one for the whole process: tests that change them take this first, so that they do not undo each other.
#[cfg(test)]
pub(crate) static CHOICES_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Gives the module the choices kept in the state file (at start and after each change).
pub fn set_choices(list: Vec<(String, bool)>) {
    *CHOICES.lock().unwrap() = list;
}

/// Gives the module who the user said skills are for (at start and after each change).
pub fn set_audiences(list: Vec<(String, String)>) {
    *AUDIENCES.lock().unwrap() = list;
}

/// Who a skill is for: what the user said, else what its place says.
pub fn audience_of(skill: &Skill) -> Audience {
    audience_in(&AUDIENCES.lock().unwrap(), skill)
}

fn audience_in(overrides: &[(String, String)], skill: &Skill) -> Audience {
    overrides.iter().find(|(id, _)| *id == skill.id).and_then(|(_, code)| Audience::from_code(code)).unwrap_or(skill.audience)
}

pub fn is_enabled(skill: &Skill) -> bool {
    enabled_in(&CHOICES.lock().unwrap(), skill)
}

fn enabled_in(choices: &[(String, bool)], skill: &Skill) -> bool {
    choices.iter().find(|(id, _)| *id == skill.id).map_or(skill.scope != Scope::System, |(_, on)| *on)
}

/// The enabled skills an agent (named as its connection names it) working in `cwd` is told about.
pub fn announced(cwd: &str, agent: Option<&str>) -> Vec<Skill> {
    enabled_for(crate::local::workspace(cwd).as_deref(), agent.and_then(Agent::of))
}

/// The enabled skills of this computer and of `project` that are for `agent`.
pub fn enabled_for(project: Option<&Path>, agent: Option<Agent>) -> Vec<Skill> {
    announced_from(&scan(project), &CHOICES.lock().unwrap(), &AUDIENCES.lock().unwrap(), agent)
}

/// A name the message box can complete after an `@`: letters, digits, `-` and `_` only.
pub fn mentionable(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The skills a message names with `@name` (as a word of its own), by their names, once each, in the order named.
pub fn mentioned(text: &str, usable: &[Skill]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let Some(name) = word.strip_prefix('@') else { continue };
        if let Some(skill) = usable.iter().find(|s| mentionable(&s.name) && s.name.eq_ignore_ascii_case(name)) {
            if !out.contains(&skill.name) {
                out.push(skill.name.clone());
            }
        }
    }
    out
}

/// What goes before a message that names skills, so the agent loads them first.
pub fn use_prompt(names: &[String]) -> String {
    format!("Use these skills for this request: load each with the `skill` tool before anything else, then follow it: {}.", names.join(", "))
}

/// The skills of `all` that are on and for `agent`, at most `MAX_ANNOUNCED`. When two of them have one name, the
/// first (the project's before the user's) stays, so every name leads to one skill.
fn announced_from(all: &[Skill], choices: &[(String, bool)], audiences: &[(String, String)], agent: Option<Agent>) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for skill in all {
        if enabled_in(choices, skill) && audience_in(audiences, skill).includes(agent) && !out.iter().any(|s| s.name.eq_ignore_ascii_case(&skill.name)) {
            out.push(skill.clone());
        }
    }
    out.truncate(MAX_ANNOUNCED);
    out
}

/// What a session's `initialize` says about the skills: name and description of each.
pub fn announcement(cwd: &str, agent: Option<&str>) -> Value {
    Value::Array(announced(cwd, agent).iter().map(|s| json!({"name": s.name, "description": s.description})).collect())
}

// ---------------------------------------------------------------------------------------- the agent's tool

/// The `skill` tool: `{name}` gives the skill's `SKILL.md` with its folder and files; `{name, file}` gives one of
/// the files that go with it (text, inside the skill's folder). Only enabled skills can be asked for.
pub fn tool_call(cwd: &str, agent: Option<&str>, params: &Value) -> Result<Value, String> {
    let wanted = params["name"].as_str().unwrap_or("").trim().to_string();
    let usable = announced(cwd, agent);
    answer(&usable, &wanted, params["file"].as_str())
}

fn answer(usable: &[Skill], wanted: &str, file: Option<&str>) -> Result<Value, String> {
    let Some(skill) = usable.iter().find(|s| s.name.eq_ignore_ascii_case(wanted)) else {
        let names: Vec<&str> = usable.iter().map(|s| s.name.as_str()).collect();
        return Err(format!("There is no skill called {wanted:?} on this computer. Skills: {}", if names.is_empty() { "none".to_string() } else { names.join(", ") }));
    };
    let text = match file {
        Some(rel) => read_inside(&skill.dir, rel)?,
        None => {
            let main = skill_file(&skill.dir).ok_or("the skill has no SKILL.md any more")?;
            let text = read_capped(&main)?;
            let (_, body) = front_matter(&text);
            let files = list_files(&skill.dir);
            let mut out = format!("Skill {}\nFolder on the user's computer: {}\n", skill.name, skill.dir.display());
            if !files.is_empty() {
                out.push_str(&format!("Files that go with it (read one with this tool's `file`; run a script with run_command, by its full path):\n{}\n", files.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")));
            }
            out.push_str("\n");
            out.push_str(body.trim_start());
            out
        }
    };
    Ok(json!({"text": text}))
}

fn read_capped(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_READ {
        return Err(format!("{} is larger than {} KB", path.display(), MAX_READ / 1024));
    }
    std::fs::read_to_string(path).map_err(|_| format!("{} is not a text file", path.display()))
}

/// A file inside `dir` (links that lead out of it do not count).
fn read_inside(dir: &Path, rel: &str) -> Result<String, String> {
    let rel = Path::new(rel);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_))) {
        return Err("`file` is a path inside the skill's folder".into());
    }
    let real = std::fs::canonicalize(dir.join(rel)).map_err(|e| format!("{}: {e}", rel.display()))?;
    let root = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
    if !real.starts_with(&root) || !real.is_file() {
        return Err("`file` is a file inside the skill's folder".into());
    }
    read_capped(&real)
}

/// The files of a skill beyond `SKILL.md`, relative, at most 60, three levels deep.
fn list_files(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: u32, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if out.len() >= 60 || p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
                continue;
            }
            if p.is_dir() && depth < 3 {
                walk(base, &p, depth + 1, out);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(base) {
                    let rel = rel.to_string_lossy().into_owned();
                    if !rel.eq_ignore_ascii_case("SKILL.md") {
                        out.push(rel);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, 0, &mut out);
    out
}

// ---------------------------------------------------------------------------------------- adding and removing

/// A folder name made of the characters every file system takes.
fn folder_name(name: &str) -> String {
    let s: String = name.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect();
    let s = s.trim_matches(|c| c == '-' || c == '.').to_string();
    if s.is_empty() { "skill".into() } else { s.chars().take(64).collect() }
}

/// What may be copied or unpacked in one go.
const MAX_FILES: usize = 4000;
const MAX_BYTES: u64 = 100 << 20;

/// The folders under `src` (itself, or at most three levels down) that have a `SKILL.md`.
fn skill_dirs(src: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        if skill_file(dir).is_some() {
            out.push(dir.to_path_buf());
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.') && n != "node_modules")).collect();
        dirs.sort();
        for d in dirs {
            walk(&d, depth - 1, out);
        }
    }
    let mut out = Vec::new();
    walk(src, 3, &mut out);
    out
}

/// Copies a folder; links are left out, so a skill cannot pull in files from elsewhere.
fn copy_tree(from: &Path, to: &Path, files: &mut usize, bytes: &mut u64) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?.flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if entry.file_name().to_string_lossy() != ".git" {
                copy_tree(&src, &dst, files, bytes)?;
            }
        } else if kind.is_file() {
            *files += 1;
            *bytes += entry.metadata().map_err(|e| e.to_string())?.len();
            if *files > MAX_FILES || *bytes > MAX_BYTES {
                return Err("the skill is too big (more than 4000 files or 100 MB)".into());
            }
            std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Adds the skills found in the folder `src` (a skill itself, or a folder with some) to `dest`. Returns their names.
/// A skill that is there already is not replaced.
pub fn install_dir(src: &Path, dest: &Path) -> Result<Vec<String>, String> {
    let found = skill_dirs(src);
    if found.is_empty() {
        return Err("No SKILL.md found there. A skill is a folder with a SKILL.md in it.".into());
    }
    let mut targets = Vec::new();
    for dir in &found {
        let skill = read_skill(dir, Scope::Added, Audience::All).ok_or("cannot read the SKILL.md")?;
        let target = dest.join(folder_name(&skill.name));
        if target.exists() {
            return Err(format!("A skill called {} is added already. Remove it first to add it again.", skill.name));
        }
        targets.push((dir, target, skill.name));
    }
    std::fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut names = Vec::new();
    for (dir, target, name) in targets {
        let (mut files, mut bytes) = (0, 0);
        if let Err(e) = copy_tree(dir, &target, &mut files, &mut bytes) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(e);
        }
        names.push(name);
    }
    Ok(names)
}

/// A folder to unpack into, new each time, in `base`.
fn scratch(base: &Path) -> Result<PathBuf, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = base.join(format!(".unpack-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Unpacks a zip into `out`: no entry may leave the folder, and the size is capped.
fn unzip(archive: impl std::io::Read + std::io::Seek, out: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(archive).map_err(|_| "That is not a zip file.".to_string())?;
    if zip.len() > MAX_FILES {
        return Err("the archive has too many files".into());
    }
    let mut bytes = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // a name with `..` or a root would write outside `out`
        let Some(rel) = entry.enclosed_name() else { return Err("the archive has a file that leads out of its folder".into()) };
        let target = out.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        // links inside an archive are not unpacked
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            continue;
        }
        bytes += entry.size();
        if bytes > MAX_BYTES {
            return Err("the archive is too big (more than 100 MB unpacked)".into());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut std::io::Read::take(&mut entry, MAX_BYTES), &mut file).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Adds the skills in a zip file. `only` limits it to the folder of that path inside the archive (a GitHub folder link).
pub fn install_zip(archive: impl std::io::Read + std::io::Seek, dest: &Path, only: Option<&str>) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let work = scratch(dest)?;
    let result = (|| {
        unzip(archive, &work)?;
        let mut root = work.clone();
        if let Some(sub) = only.map(|s| s.trim_matches('/')).filter(|s| !s.is_empty()) {
            // the one folder GitHub puts everything in comes first
            let top = std::fs::read_dir(&work).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).find(|p| p.is_dir());
            root = top.map(|t| t.join(sub)).filter(|p| p.is_dir()).ok_or_else(|| format!("There is no folder {sub} in the archive."))?;
        }
        install_dir(&root, dest)
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

pub fn install_zip_file(path: &Path, dest: &Path) -> Result<Vec<String>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    install_zip(file, dest, None)
}

/// Where a link to GitHub, or to a zip, can be fetched: the zip's address, and the folder inside it when the link is
/// to a folder of the repository.
pub fn download_address(link: &str) -> Result<(String, Option<String>), String> {
    let link = link.trim();
    let rest = link.strip_prefix("https://github.com/").or_else(|| link.strip_prefix("http://github.com/"));
    if let Some(rest) = rest {
        let parts: Vec<&str> = rest.trim_end_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        let [owner, repo, tail @ ..] = parts.as_slice() else { return Err("A GitHub link looks like https://github.com/owner/repo".into()) };
        let repo = repo.trim_end_matches(".git");
        return Ok(match tail {
            [] => (format!("https://codeload.github.com/{owner}/{repo}/zip/HEAD"), None),
            ["tree", branch, path @ ..] => (format!("https://codeload.github.com/{owner}/{repo}/zip/refs/heads/{branch}"), (!path.is_empty()).then(|| path.join("/"))),
            _ => return Err("A GitHub link looks like https://github.com/owner/repo or .../tree/main/folder".into()),
        });
    }
    if link.starts_with("https://") && link.split(['?', '#']).next().is_some_and(|p| p.to_lowercase().ends_with(".zip")) {
        return Ok((link.to_string(), None));
    }
    Err("Paste the link of a GitHub repository (or of a folder in it), or of a .zip file.".into())
}

/// Downloads and adds the skills a link leads to. Blocks: run it off the UI thread.
pub fn install_link(link: &str, dest: &Path) -> Result<Vec<String>, String> {
    let (address, only) = download_address(link)?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(90))).build().into();
    let mut response = agent.get(&address).call().map_err(|e| format!("Could not download it: {e}"))?;
    let bytes = response.body_mut().with_config().limit(MAX_BYTES).read_to_vec().map_err(|e| format!("Could not download it: {e}"))?;
    install_zip(std::io::Cursor::new(bytes), dest, only.as_deref())
}

/// Makes a new skill in `dest` with a `SKILL.md` to fill in. Returns it.
pub fn create(dest: &Path, name: &str, description: &str) -> Result<Skill, String> {
    let name = one_line(name, 64);
    if name.is_empty() {
        return Err("Give the skill a name.".into());
    }
    let dir = dest.join(folder_name(&name));
    if dir.exists() {
        return Err(format!("A skill called {name} exists already."));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let description = one_line(description, MAX_DESCRIPTION);
    let description = if description.is_empty() { "Use when …".to_string() } else { description };
    let text = format!("---\nname: {}\ndescription: {}\n---\n\n# {}\n\nSay here what to do, step by step, when this skill is called for.\n", folder_name(&name), quote(&description), name);
    std::fs::write(dir.join("SKILL.md"), text).map_err(|e| e.to_string())?;
    read_skill(&dir, Scope::Added, Audience::All).ok_or_else(|| "cannot read the new skill".to_string())
}

/// A front matter value that stays one value whatever it contains.
fn quote(s: &str) -> String {
    if s.is_empty() || s.contains([':', '#', '\'', '"', '[', ']', '{', '}', ',', '&', '*', '!', '|', '>', '%', '@', '`']) || s.starts_with(['-', '?']) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        s.to_string()
    }
}

/// Deletes a skill that V9 added (a link to one is only unlinked). The skills of other tools are never touched.
pub fn remove(skill: &Skill, dest: &Path) -> Result<(), String> {
    let root = std::fs::canonicalize(dest).map_err(|e| e.to_string())?;
    let inside = skill.dir.starts_with(&root) && skill.dir != root;
    if !inside {
        return Err("Only skills added through V9 can be removed here.".into());
    }
    std::fs::remove_dir_all(&skill.dir).map_err(|e| format!("{}: {e}", skill.dir.display()))
}

#[cfg(test)]
mod tests;

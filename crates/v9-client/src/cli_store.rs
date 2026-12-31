//! The client's SQLite database (`~/.v9/client.db`): the messages the CLI monitors receive, and the settings of
//! those monitors. Every call opens its own connection (WAL), so the watcher thread and the UI never block each other.
use rusqlite::{params, Connection};
use std::path::PathBuf;

/// A message that came in through a CLI monitor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Incoming {
    pub id: i64,
    /// The CLI plugin it came through ("dingtalk").
    pub source: String,
    /// De-duplication key given by the platform.
    pub event_id: String,
    pub sender: String,
    pub conversation: String,
    /// The platform's id of the conversation (what `--chat-id` takes).
    pub chat_id: String,
    /// It needs attention: it @ mentions the user, or it is a private message.
    pub mentioned: bool,
    /// A private chat (not a group).
    pub direct: bool,
    pub content: String,
    /// Unix milliseconds.
    pub time: i64,
    /// Whether the bot has been told.
    pub notified: bool,
}

pub fn path() -> PathBuf {
    // the file `main` named for the whole program (the connections are in it too); without that, as before
    if let Some(chosen) = crate::store::database() {
        return chosen.to_path_buf();
    }
    std::env::var_os("V9_CLIENT_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".v9").join("client.db"))
}

/// The paths whose tables and columns have been made in this run: the UI asks the store many times a second, and
/// making them again (three failing ALTERs among them) on each call made the page stutter.
static READY: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn open() -> rusqlite::Result<Connection> {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let c = Connection::open(&p)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    if READY.lock().map(|r| r.contains(&p)).unwrap_or(false) {
        return Ok(c);
    }
    let _ = c.pragma_update(None, "journal_mode", "WAL");
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS cli_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source TEXT NOT NULL,
            event_id TEXT NOT NULL,
            sender TEXT NOT NULL DEFAULT '',
            conversation TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL DEFAULT '',
            time INTEGER NOT NULL,
            notified INTEGER NOT NULL DEFAULT 0,
            UNIQUE(source, event_id)
        );
        CREATE INDEX IF NOT EXISTS cli_messages_time ON cli_messages(time DESC);
        CREATE TABLE IF NOT EXISTS cli_follows (chat_id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', last_at INTEGER NOT NULL, since INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS cli_assignments (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chat_id TEXT NOT NULL,
            chat_title TEXT NOT NULL DEFAULT '',
            assignee TEXT NOT NULL,
            reporter TEXT NOT NULL DEFAULT '',
            summary TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'open',
            note TEXT NOT NULL DEFAULT '',
            created INTEGER NOT NULL,
            updated INTEGER NOT NULL,
            reminded INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS cli_people (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL DEFAULT '', role TEXT NOT NULL DEFAULT '', scope TEXT NOT NULL DEFAULT '', leader INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS cli_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    // columns added later
    let _ = c.execute("ALTER TABLE cli_messages ADD COLUMN chat_id TEXT NOT NULL DEFAULT ''", []);
    let _ = c.execute("ALTER TABLE cli_messages ADD COLUMN mentioned INTEGER NOT NULL DEFAULT 0", []);
    let _ = c.execute("ALTER TABLE cli_messages ADD COLUMN direct INTEGER NOT NULL DEFAULT 0", []);
    let _ = c.execute("ALTER TABLE cli_follows ADD COLUMN since INTEGER NOT NULL DEFAULT 0", []);
    if let Ok(mut ready) = READY.lock() {
        ready.push(p);
    }
    Ok(c)
}

/// A matter a bot handed to someone from a group chat, and how it stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Assignment {
    pub id: i64,
    pub chat_id: String,
    pub chat_title: String,
    pub assignee: String,
    /// Who raised it in the group.
    pub reporter: String,
    pub summary: String,
    /// "open", "done" or "cancelled".
    pub status: String,
    pub note: String,
    /// Unix milliseconds.
    pub created: i64,
    pub updated: i64,
    pub reminded: i64,
}

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

pub fn assignments(chat_id: Option<&str>, open_only: bool) -> Vec<Assignment> {
    let Ok(c) = open() else { return Vec::new() };
    let Ok(mut q) = c.prepare("SELECT id, chat_id, chat_title, assignee, reporter, summary, status, note, created, updated, reminded FROM cli_assignments ORDER BY (status = 'open') DESC, updated DESC LIMIT 300") else { return Vec::new() };
    q.query_map([], |r| {
        Ok(Assignment { id: r.get(0)?, chat_id: r.get(1)?, chat_title: r.get(2)?, assignee: r.get(3)?, reporter: r.get(4)?, summary: r.get(5)?, status: r.get(6)?, note: r.get(7)?, created: r.get(8)?, updated: r.get(9)?, reminded: r.get(10)? })
    })
    .map(|rows| rows.flatten().filter(|a| chat_id.is_none_or(|c| a.chat_id == c) && (!open_only || a.status == "open")).collect())
    .unwrap_or_default()
}

pub fn add_assignment(chat_id: &str, chat_title: &str, assignee: &str, reporter: &str, summary: &str) -> Option<i64> {
    let c = open().ok()?;
    let t = now_ms();
    c.execute("INSERT INTO cli_assignments (chat_id, chat_title, assignee, reporter, summary, created, updated) VALUES (?1,?2,?3,?4,?5,?6,?6)", params![chat_id, chat_title, assignee, reporter, summary, t]).ok()?;
    Some(c.last_insert_rowid())
}

pub fn update_assignment(id: i64, status: Option<&str>, note: Option<&str>) -> bool {
    let Ok(c) = open() else { return false };
    let t = now_ms();
    let mut n = 0;
    if let Some(st) = status.filter(|s| matches!(*s, "open" | "done" | "cancelled")) {
        n += c.execute("UPDATE cli_assignments SET status = ?2, updated = ?3 WHERE id = ?1", params![id, st, t]).unwrap_or(0);
    }
    if let Some(note) = note {
        n += c.execute("UPDATE cli_assignments SET note = ?2, updated = ?3 WHERE id = ?1", params![id, note, t]).unwrap_or(0);
    }
    n > 0
}

/// Something happened for the open matters of a chat (the assignee wrote there): they are not stale.
pub fn touch_assignments(chat_id: &str, assignee: &str, at: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("UPDATE cli_assignments SET updated = ?3 WHERE chat_id = ?1 AND assignee = ?2 AND status = 'open' AND updated < ?3", params![chat_id, assignee, at]);
    }
}

pub fn mark_reminded(id: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("UPDATE cli_assignments SET reminded = ?2 WHERE id = ?1", params![id, now_ms()]);
    }
}

pub fn delete_assignment(id: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("DELETE FROM cli_assignments WHERE id = ?1", params![id]);
    }
}

/// Chats that still have something open: they are followed until it is closed.
pub fn open_chats() -> Vec<String> {
    assignments(None, true).into_iter().map(|a| a.chat_id).collect()
}

/// A colleague the bots know about: what they are responsible for, and what may be talked about with them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub id: i64,
    pub name: String,
    pub role: String,
    /// The matters they handle, and what the bot may talk to them about.
    pub scope: String,
    /// A leader: told about things through the user, never handed work from a group.
    pub leader: bool,
}

pub fn people() -> Vec<Person> {
    let Ok(c) = open() else { return Vec::new() };
    let Ok(mut q) = c.prepare("SELECT id, name, role, scope, leader FROM cli_people ORDER BY id") else { return Vec::new() };
    q.query_map([], |r| Ok(Person { id: r.get(0)?, name: r.get(1)?, role: r.get(2)?, scope: r.get(3)?, leader: r.get::<_, i64>(4)? != 0 }))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// Saves a person; a new one (id 0) gets its id.
pub fn save_person(p: &mut Person) {
    let Ok(c) = open() else { return };
    if p.id == 0 {
        if c.execute("INSERT INTO cli_people (name, role, scope, leader) VALUES (?1,?2,?3,?4)", params![p.name, p.role, p.scope, p.leader as i64]).is_ok() {
            p.id = c.last_insert_rowid();
        }
    } else {
        let _ = c.execute("UPDATE cli_people SET name = ?2, role = ?3, scope = ?4, leader = ?5 WHERE id = ?1", params![p.id, p.name, p.role, p.scope, p.leader as i64]);
    }
}

pub fn delete_person(id: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("DELETE FROM cli_people WHERE id = ?1", params![id]);
    }
}

/// Stores a message and returns its row id. A message stored before (same event id) comes back only when this
/// copy tells that it @ mentions the user and the first copy did not (the group's stream can be faster).
pub fn insert(m: &Incoming) -> Option<i64> {
    // the streams run on threads of their own: look-up and insert of one message must not interleave
    static INSERTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = INSERTING.lock().unwrap_or_else(|e| e.into_inner());
    let c = open().ok()?;
    // The event id names a delivery, not the message: the same message can come twice (two streams, or the stream and
    // the bus) under two ids. The same chat, sender, millisecond and text is the same message: use the first copy's id.
    let mut m = m.clone();
    if let Ok(first) = c.query_row(
        "SELECT event_id FROM cli_messages WHERE source = ?1 AND chat_id = ?2 AND sender = ?3 AND time = ?4 AND content = ?5 ORDER BY id LIMIT 1",
        params![m.source, m.chat_id, m.sender, m.time, m.content],
        |r| r.get::<_, String>(0),
    ) {
        m.event_id = first;
    }
    let m = &m;
    let n = c
        .execute(
            "INSERT OR IGNORE INTO cli_messages (source, event_id, sender, conversation, chat_id, mentioned, content, time, notified, direct) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,?9)",
            params![m.source, m.event_id, m.sender, m.conversation, m.chat_id, m.mentioned as i64, m.content, m.time, m.direct as i64],
        )
        .ok()?;
    if n > 0 {
        return Some(c.last_insert_rowid());
    }
    if m.mentioned {
        let up = c.execute("UPDATE cli_messages SET mentioned = 1 WHERE source = ?1 AND event_id = ?2 AND mentioned = 0 AND notified = 0", params![m.source, m.event_id]).ok()?;
        if up > 0 {
            return c.query_row("SELECT id FROM cli_messages WHERE source = ?1 AND event_id = ?2", params![m.source, m.event_id], |r| r.get(0)).ok();
        }
    }
    None
}

pub fn recent(source: &str, limit: usize) -> Vec<Incoming> {
    let Ok(c) = open() else { return Vec::new() };
    let Ok(mut q) = c.prepare("SELECT id, source, event_id, sender, conversation, content, time, notified, chat_id, mentioned, direct FROM cli_messages WHERE source = ?1 ORDER BY time DESC, id DESC LIMIT ?2") else { return Vec::new() };
    q.query_map(params![source, limit as i64], |r| {
        Ok(Incoming { id: r.get(0)?, source: r.get(1)?, event_id: r.get(2)?, sender: r.get(3)?, conversation: r.get(4)?, content: r.get(5)?, time: r.get(6)?, notified: r.get::<_, i64>(7)? != 0, chat_id: r.get(8)?, mentioned: r.get::<_, i64>(9)? != 0, direct: r.get::<_, i64>(10)? != 0 })
    })
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

pub fn count(source: &str) -> i64 {
    open().and_then(|c| c.query_row("SELECT COUNT(*) FROM cli_messages WHERE source = ?1", params![source], |r| r.get(0))).unwrap_or(0)
}

pub fn mark_notified(id: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("UPDATE cli_messages SET notified = 1 WHERE id = ?1", params![id]);
    }
}

/// Messages stored but whose bot has not been told yet (the app was closed, or no bot was chosen).
pub fn pending(source: &str, limit: usize) -> Vec<Incoming> {
    let mut rows: Vec<Incoming> = recent(source, 500).into_iter().filter(|m| !m.notified).collect();
    rows.reverse();
    rows.truncate(limit);
    rows
}

/// Since when a group is followed (the time of the @ that began it), or 0 when it is not.
pub fn follow_since(chat_id: &str) -> i64 {
    open().ok().and_then(|c| c.query_row("SELECT since FROM cli_follows WHERE chat_id = ?1", params![chat_id], |r| r.get(0)).ok()).unwrap_or(0)
}

/// What the conversation said lately, oldest first: the messages nobody was told about that came at or after `since`
/// (0: all of them), and up to `context` messages before them, told or not.
pub fn chat_batch(chat_id: &str, context: usize, max_new: usize, since: i64) -> (Vec<Incoming>, Vec<Incoming>) {
    let rows: Vec<Incoming> = recent("dingtalk", 2000).into_iter().filter(|m| m.chat_id == chat_id).collect();
    let mut new: Vec<Incoming> = rows.iter().filter(|m| !m.notified && m.time >= since).take(max_new).cloned().collect();
    let oldest = new.last().map(|m| (m.time, m.id));
    let mut before: Vec<Incoming> = rows.into_iter().filter(|m| oldest.is_none_or(|o| (m.time, m.id) < o) && (m.notified || m.time < since)).take(context).collect();
    new.reverse();
    before.reverse();
    (before, new)
}

pub fn follow(chat_id: &str, title: &str, at: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("INSERT INTO cli_follows (chat_id, title, last_at, since) VALUES (?1,?2,?3,?3) ON CONFLICT(chat_id) DO UPDATE SET last_at = excluded.last_at", params![chat_id, title, at]);
    }
}

pub fn touch_follow(chat_id: &str, at: i64) {
    if let Ok(c) = open() {
        let _ = c.execute("UPDATE cli_follows SET last_at = ?2 WHERE chat_id = ?1", params![chat_id, at]);
    }
}

pub fn unfollow(chat_id: &str) {
    if let Ok(c) = open() {
        let _ = c.execute("DELETE FROM cli_follows WHERE chat_id = ?1", params![chat_id]);
    }
}

/// The conversations being followed: (chat id, title, last activity in unix ms).
pub fn follows() -> Vec<(String, String, i64)> {
    let Ok(c) = open() else { return Vec::new() };
    let Ok(mut q) = c.prepare("SELECT chat_id, title, last_at FROM cli_follows ORDER BY last_at DESC") else { return Vec::new() };
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|r| r.flatten().collect()).unwrap_or_default()
}

pub fn clear(source: &str) {
    if let Ok(c) = open() {
        let _ = c.execute("DELETE FROM cli_messages WHERE source = ?1", params![source]);
    }
}

pub fn get_setting(key: &str) -> Option<String> {
    open().ok()?.query_row("SELECT value FROM cli_settings WHERE key = ?1", params![key], |r| r.get(0)).ok()
}

pub fn set_setting(key: &str, value: &str) {
    if let Ok(c) = open() {
        let _ = c.execute("INSERT INTO cli_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value]);
    }
}

/// Reads a message out of one NDJSON line of `dws event`. The fields are at the top, or inside `payload`.
pub fn parse_dingtalk(line: &str) -> Option<Incoming> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let pick = |key: &str| -> String {
        [&v, &v["payload"], &v["payload"]["body"]].iter().find_map(|o| o[key].as_str().filter(|s| !s.is_empty())).unwrap_or("").to_string()
    };
    let content = pick("content");
    let sender = pick("sender");
    if content.is_empty() && sender.is_empty() {
        return None;
    }
    let time = [&v, &v["payload"]].iter().find_map(|o| o["event_time"].as_i64().or_else(|| o["timestamp"].as_i64())).unwrap_or_else(|| chrono::Local::now().timestamp_millis());
    let mut event_id = pick("event_id");
    if event_id.is_empty() {
        event_id = pick("message_id");
    }
    if event_id.is_empty() {
        event_id = format!("{time}-{}", content.len());
    }
    let chat_id = pick("conversation_id");
    let conversation = {
        let title = pick("conversation_title");
        if title.is_empty() { chat_id.clone() } else { title }
    };
    let kind = pick("type");
    let direct = kind.contains("o2o");
    let mentioned = kind.contains("receive_at") || direct;
    Some(Incoming { id: 0, source: "dingtalk".into(), event_id, sender: if sender.is_empty() { pick("sender_open_dingtalk_id") } else { sender }, conversation, chat_id, mentioned, direct, content, time, notified: false })
}

/// What the DingTalk monitor keeps: everything, or only the groups and people the user ticked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    /// Only the ticked groups (`groups`); other groups are ignored, @ mentions included.
    pub groups_only: bool,
    /// Only the ticked people (`people`) in private chats.
    pub people_only: bool,
    /// (conversation id, name)
    pub groups: Vec<(String, String)>,
    /// (name, other name the events may use)
    pub people: Vec<(String, String)>,
}
impl Scope {
    pub fn load() -> Self {
        let pairs = |key: &str| -> Vec<(String, String)> {
            get_setting(key).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
        };
        Self {
            groups_only: get_setting("dingtalk.groups_only").as_deref() == Some("1"),
            people_only: get_setting("dingtalk.people_only").as_deref() == Some("1"),
            groups: pairs("dingtalk.groups"),
            people: pairs("dingtalk.contacts"),
        }
    }
    pub fn save(&self) {
        set_setting("dingtalk.groups_only", if self.groups_only { "1" } else { "0" });
        set_setting("dingtalk.people_only", if self.people_only { "1" } else { "0" });
        set_setting("dingtalk.groups", &serde_json::to_string(&self.groups).unwrap_or_default());
        set_setting("dingtalk.contacts", &serde_json::to_string(&self.people).unwrap_or_default());
    }
    /// Whether a message is within what the user chose to watch.
    pub fn allows(&self, m: &Incoming) -> bool {
        if m.direct {
            !self.people_only || self.people.iter().any(|(a, b)| m.sender == *a || (!b.is_empty() && m.sender == *b))
        } else {
            !self.groups_only || self.groups.iter().any(|(id, _)| *id == m.chat_id)
        }
    }
}

/// An entry of the group or contact list the user picks from.
#[derive(Clone, Debug, Default)]
pub struct Pickable {
    pub id: String,
    pub name: String,
    pub alias: String,
    pub detail: String,
}

/// Reads the groups the user joined, or the contacts (friends, or a search among the colleagues), with the DingTalk CLI.
/// This is the user's own read from the page; it changes nothing.
pub fn load_pickables(executable: &str, groups: bool, query: &str) -> Result<Vec<Pickable>, String> {
    let mut command = std::process::Command::new(executable);
    if groups {
        command.args(["chat", "+my-groups", "--page-all", "--limit", "200"]);
    } else if query.trim().is_empty() {
        command.args(["contact", "+friend-list", "--page-all", "--size", "100"]);
    } else {
        command.args(["contact", "user", "search", "--query", query.trim()]);
    }
    let out = command.args(["-f", "json", "--yes"]).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        if err.is_empty() { "The DingTalk CLI gave no list. Is it signed in?".to_string() } else { err.chars().take(200).collect() }
    })?;
    Ok(parse_pickables(&v, groups))
}

pub fn parse_pickables(v: &serde_json::Value, groups: bool) -> Vec<Pickable> {
    let root = if v["data"].is_object() || v["data"].is_array() { &v["data"] } else { v };
    let text = |o: &serde_json::Value, k: &str| o[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let list = if groups { &root["groups"] } else if root["friends"].is_array() { &root["friends"] } else { &root["result"] };
    let mut out: Vec<Pickable> = list
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|o| {
                    if groups {
                        let id = text(o, "conversationId")?;
                        let detail = o["memberCount"].as_i64().map(|n| n.to_string()).unwrap_or_default();
                        Some(Pickable { name: text(o, "name").unwrap_or_else(|| id.clone()), id, alias: String::new(), detail })
                    } else {
                        let nick = text(o, "nick");
                        let name = text(o, "name");
                        let shown = name.clone().or_else(|| nick.clone())?;
                        let alias = if nick.is_some() && nick != name { nick.clone().unwrap_or_default() } else { String::new() };
                        let alias = if alias == shown { String::new() } else { alias };
                        Some(Pickable { id: text(o, "openDingTalkId").unwrap_or_default(), name: shown, alias, detail: text(o, "title").unwrap_or_default() })
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.id == b.id && !a.id.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The tests point the store at files of their own through the environment: one at a time.
    static DB: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn assignments_are_kept_and_closed() {
        let _db = DB.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("v9-assign-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("V9_CLIENT_DB", dir.join("c.db"));
        let id = add_assignment("cidA", "Bug group", "王工", "李四", "login fails").unwrap();
        assert_eq!(assignments(Some("cidA"), true).len(), 1);
        assert!(assignments(Some("cidB"), true).is_empty());
        assert_eq!(open_chats(), vec!["cidA".to_string()]);
        assert!(update_assignment(id, Some("done"), Some("fixed in 1.2")));
        assert!(!update_assignment(id, Some("bogus"), None));
        assert!(assignments(None, true).is_empty());
        assert_eq!(assignments(None, false)[0].note, "fixed in 1.2");
        delete_assignment(id);
        assert!(assignments(None, false).is_empty());
    }

    #[test]
    fn parses_flat_and_enveloped_events() {
        let a = parse_dingtalk(r#"{"event_id":"e1","sender":"张三","content":"hi","conversation_id":"cid1","event_time":1700000000000}"#).unwrap();
        assert_eq!((a.sender.as_str(), a.content.as_str(), a.time), ("张三", "hi", 1700000000000));
        let b = parse_dingtalk(r#"{"payload":{"event_id":"e2","sender":"李四","content":"yo"}}"#).unwrap();
        assert_eq!((b.event_id.as_str(), b.sender.as_str()), ("e2", "李四"));
        assert!(parse_dingtalk("[event] ready").is_none());
        let c = parse_dingtalk(r#"{"type":"user_im_message_receive_at","sender":"a","content":"x","conversation_id":"cid9"}"#).unwrap();
        assert!(c.mentioned && !c.direct);
        let d = parse_dingtalk(r#"{"type":"user_im_message_receive_o2o_all","sender":"b","content":"y","conversation_id":"cid8"}"#).unwrap();
        assert!(d.mentioned && d.direct);
        assert_eq!(c.chat_id, "cid9");
    }

    #[test]
    fn scope_limits_what_is_kept() {
        let mut scope = Scope::default();
        let group = Incoming { chat_id: "cidA".into(), sender: "A".into(), ..Default::default() };
        let direct = Incoming { direct: true, sender: "李森".into(), ..Default::default() };
        assert!(scope.allows(&group) && scope.allows(&direct));
        scope.groups_only = true;
        scope.people_only = true;
        assert!(!scope.allows(&group) && !scope.allows(&direct));
        scope.groups.push(("cidA".into(), "Bugs".into()));
        scope.people.push(("Lee".into(), "李森".into()));
        assert!(scope.allows(&group) && scope.allows(&direct));
    }

    #[test]
    fn lists_are_read_from_cli_output() {
        let groups = serde_json::json!({"groups":[{"conversationId":"cid1","name":"Bugs","memberCount":9},{"name":"no id"}]});
        let g = parse_pickables(&groups, true);
        assert_eq!((g.len(), g[0].id.as_str(), g[0].detail.as_str()), (1, "cid1", "9"));
        let people = serde_json::json!({"ok":true,"data":{"friends":[{"nick":"李森","openDingTalkId":"D1"}]}});
        assert_eq!(parse_pickables(&people, false)[0].name, "李森");
        let found = serde_json::json!({"result":[{"name":"李新军","nick":"Lee","openDingTalkId":"D2","title":"Director"}]});
        let f = parse_pickables(&found, false);
        assert_eq!((f[0].name.as_str(), f[0].alias.as_str()), ("李新军", "Lee"));
    }

    #[test]
    fn the_choice_survives_a_restart() {
        let _db = DB.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("v9-scope-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("V9_CLIENT_DB", dir.join("s.db"));
        let scope = Scope { groups_only: true, people_only: true, groups: vec![("cidA".into(), "Bugs".into())], people: vec![("李森".into(), String::new())] };
        scope.save();
        assert_eq!(Scope::load(), scope);
    }

    #[test]
    fn one_message_delivered_twice_under_two_event_ids_is_stored_once() {
        let _db = DB.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("v9-twice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("V9_CLIENT_DB", dir.join("t.db"));
        let m = |event: &str, mentioned: bool| Incoming { source: "dingtalk".into(), event_id: event.into(), sender: "A".into(), chat_id: "cidT".into(), mentioned, content: "hi".into(), time: 7, ..Default::default() };
        let first = insert(&m("e1", false));
        assert!(first.is_some());
        assert!(insert(&m("e2", false)).is_none(), "the second delivery is the same message");
        // the second copy knows it @ mentions the user: that is handed on once
        assert_eq!(insert(&m("e3", true)), first);
        assert!(insert(&m("e4", true)).is_none());
        assert_eq!(recent("dingtalk", 10).iter().filter(|x| x.chat_id == "cidT").count(), 1);
    }

    #[test]
    fn a_group_hands_over_what_came_after_the_at_with_a_little_before() {
        let _db = DB.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("v9-since-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("V9_CLIENT_DB", dir.join("b.db"));
        let m = |n: i64, mentioned: bool| Incoming { source: "dingtalk".into(), event_id: format!("e{n}"), sender: "A".into(), chat_id: "cidB".into(), mentioned, content: format!("m{n}"), time: n, ..Default::default() };
        for n in 1..=15 {
            insert(&m(n, n == 12));
        }
        follow("cidB", "G", 12);
        assert_eq!(follow_since("cidB"), 12);
        follow("cidB", "G", 20); // a later @ does not move the start
        assert_eq!(follow_since("cidB"), 12);
        let (before, new) = chat_batch("cidB", 10, 60, follow_since("cidB"));
        assert_eq!(new.iter().map(|x| x.time).collect::<Vec<_>>(), vec![12, 13, 14, 15]);
        assert_eq!(before.iter().map(|x| x.time).collect::<Vec<_>>(), (2..=11).collect::<Vec<_>>());
        // without a start (private chats): everything not told yet
        assert_eq!(chat_batch("cidB", 10, 60, 0).1.len(), 15);
    }
}

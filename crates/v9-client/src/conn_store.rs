//! The connections (where the agents are) in the client's SQLite database, next to the CLI monitors' tables.
//! Both kinds are kept here: the ones the user added, and the ones the platform gave with their address and
//! token (the client connects to those directly). The window works on a list in memory, as before; this file
//! keeps it between runs.
//!
//! Connections used to live in `state.json`. [`merge_legacy`] takes over what is only there, and `store`
//! stops writing them into the JSON once the database holds them.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection as Db};

use crate::model::Connection;

/// Where the database of the state file at `state` is. The program names one database for everything it
/// keeps there (see `store::use_database`, called once from `main`); without that (tests, other tools) it is
/// `client.db` beside `state.json`, and for a state file with another name a database of its own beside it,
/// so that nothing shares one by accident.
pub fn db_path(state: &Path) -> PathBuf {
    resolve(crate::store::database(), state)
}

/// [`db_path`] with the program's choice, if any, given.
pub fn resolve(chosen: Option<&Path>, state: &Path) -> PathBuf {
    if let Some(chosen) = chosen {
        return chosen.to_path_buf();
    }
    if state.file_name().is_some_and(|n| n == "state.json") {
        state.with_file_name("client.db")
    } else {
        state.with_extension("db")
    }
}

fn open(path: &Path) -> rusqlite::Result<Db> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let db = Db::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    let _ = db.pragma_update(None, "journal_mode", "WAL");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS connections (
            id TEXT PRIMARY KEY,
            position INTEGER NOT NULL,
            name TEXT NOT NULL DEFAULT '',
            address TEXT NOT NULL DEFAULT '',
            token TEXT NOT NULL DEFAULT '',
            agent TEXT NOT NULL DEFAULT '',
            preset INTEGER
        );",
    )?;
    // tokens are in it: readable by the owner only
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(db)
}

/// Every connection, in the order the window lists them.
pub fn load(path: &Path) -> rusqlite::Result<Vec<Connection>> {
    let db = open(path)?;
    let mut statement = db.prepare("SELECT id, name, address, token, agent, preset FROM connections ORDER BY position, rowid")?;
    let rows = statement.query_map([], |r| {
        Ok(Connection { id: r.get(0)?, name: r.get(1)?, address: r.get(2)?, token: r.get(3)?, agent: r.get(4)?, preset: r.get::<_, Option<i64>>(5)?.map(|p| p as u64) })
    })?;
    rows.collect()
}

/// Makes the table hold exactly `list`, in that order. All or nothing.
pub fn replace_all(path: &Path, list: &[Connection]) -> rusqlite::Result<()> {
    let mut db = open(path)?;
    let tx = db.transaction()?;
    {
        let mut upsert = tx.prepare(
            "INSERT INTO connections (id, position, name, address, token, agent, preset) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET position = ?2, name = ?3, address = ?4, token = ?5, agent = ?6, preset = ?7",
        )?;
        for (n, c) in list.iter().enumerate() {
            upsert.execute(params![c.id, n as i64, c.name, c.address, c.token, c.agent, c.preset.map(|p| p as i64)])?;
        }
    }
    // the ones that are no longer in the list
    let keep: std::collections::HashSet<&str> = list.iter().map(|c| c.id.as_str()).collect();
    let stored: Vec<String> = tx.prepare("SELECT id FROM connections")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in stored.iter().filter(|id| !keep.contains(id.as_str())) {
        tx.execute("DELETE FROM connections WHERE id = ?1", params![id])?;
    }
    tx.commit()
}

/// What `state.json` of an older version holds that the database does not: checked one by one (by id) and
/// put into the database. Returns the full list to work with (the database's, then those that were missing)
/// and how many were taken over; `None` when the database cannot be used (the JSON stays the keeper).
pub fn merge_legacy(path: &Path, legacy: &[Connection]) -> Option<(Vec<Connection>, usize)> {
    // nothing to take over and no database yet: there is nothing to make
    if legacy.is_empty() && !path.exists() {
        return Some((Vec::new(), 0));
    }
    let mut stored = load(path).ok()?;
    let missing: Vec<Connection> = legacy.iter().filter(|c| !stored.iter().any(|s| s.id == c.id)).cloned().collect();
    if missing.is_empty() {
        return Some((stored, 0));
    }
    let taken = missing.len();
    stored.extend(missing);
    replace_all(path, &stored).ok()?;
    Some((stored, taken))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str, name: &str, preset: Option<u64>) -> Connection {
        Connection { id: id.into(), name: name.into(), address: format!("{id}.example:9765"), token: format!("token-{id}"), agent: "Claude".into(), preset }
    }

    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!("v9-conn-{}", crate::model::new_id())).join("client.db")
    }

    #[test]
    fn what_is_saved_comes_back_in_order_with_every_field() {
        let path = temp();
        assert_eq!(load(&path).unwrap(), vec![], "a new database is empty");
        let list = vec![conn("b", "Second", None), conn("a", "First", Some(7)), conn("c", "Third", None)];
        replace_all(&path, &list).unwrap();
        assert_eq!(load(&path).unwrap(), list);
        // a change, a removal, a new one, another order
        let list = vec![conn("c", "Third, renamed", None), conn("d", "New", Some(9)), conn("b", "Second", None)];
        replace_all(&path, &list).unwrap();
        assert_eq!(load(&path).unwrap(), list);
        replace_all(&path, &[]).unwrap();
        assert!(load(&path).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn connections_from_the_old_file_are_checked_and_taken_over_once() {
        let path = temp();
        let old = vec![conn("a", "From JSON", None), conn("b", "Platform one", Some(3))];
        let (list, taken) = merge_legacy(&path, &old).unwrap();
        assert_eq!((list.clone(), taken), (old.clone(), 2));
        assert_eq!(load(&path).unwrap(), old, "they are in the database now");
        // the same again: nothing is taken twice
        assert_eq!(merge_legacy(&path, &old).unwrap().1, 0);
        // the database is the keeper: what it has changed or lost since is not undone by an old file
        let mut now = old.clone();
        now[0].name = "Renamed in the app".into();
        now.remove(1);
        replace_all(&path, &now).unwrap();
        let (list, taken) = merge_legacy(&path, std::slice::from_ref(&old[0])).unwrap();
        assert_eq!((list, taken), (now, 0));
        // an old file with one more that the database does not know
        let extra = conn("z", "Only in JSON", None);
        let (list, taken) = merge_legacy(&path, std::slice::from_ref(&extra)).unwrap();
        assert_eq!(taken, 1);
        assert_eq!(list.last(), Some(&extra));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_state_file_gets_a_database_of_its_own_unless_the_program_named_one() {
        assert_eq!(resolve(None, Path::new("/home/a/.v9/state.json")), PathBuf::from("/home/a/.v9/client.db"));
        assert_eq!(resolve(None, Path::new("/tmp/v9-chat-1.json")), PathBuf::from("/tmp/v9-chat-1.db"));
        // one database for everything: the name given at start wins over where the state file is
        assert_eq!(resolve(Some(Path::new("/data/v9.db")), Path::new("/home/a/.v9/state.json")), PathBuf::from("/data/v9.db"));
    }

    #[test]
    fn an_unusable_database_is_reported_so_the_json_keeps_the_connections() {
        // a directory where the file should be
        let dir = std::env::temp_dir().join(format!("v9-conn-bad-{}", crate::model::new_id()));
        std::fs::create_dir_all(dir.join("client.db")).unwrap();
        let path = dir.join("client.db");
        assert!(load(&path).is_err());
        assert!(merge_legacy(&path, &[conn("a", "x", None)]).is_none());
        assert!(replace_all(&path, &[conn("a", "x", None)]).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The CLI monitors keep their tables in the same file (`cli_store`): both sides write at once, each on a
    /// connection of its own, and neither fails or loses anything.
    #[test]
    fn the_connections_and_the_cli_tables_can_share_one_file_while_both_write() {
        let path = temp();
        // the CLI side, as `cli_store` opens it: WAL, five seconds of patience, its own tables
        let cli = |path: PathBuf| {
            std::thread::spawn(move || {
                let db = Db::open(&path).unwrap();
                db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
                let _ = db.pragma_update(None, "journal_mode", "WAL");
                db.execute_batch("CREATE TABLE IF NOT EXISTS cli_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, event_id TEXT NOT NULL, content TEXT NOT NULL DEFAULT '', UNIQUE(source, event_id));").unwrap();
                for n in 0..300 {
                    db.execute("INSERT OR IGNORE INTO cli_messages (source, event_id, content) VALUES ('dingtalk', ?1, 'hi')", params![format!("e{n}")]).unwrap();
                }
            })
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let writer = cli(path.clone());
        for round in 0..150 {
            let list = vec![conn("a", &format!("round {round}"), None), conn("b", "B", Some(1))];
            replace_all(&path, &list).unwrap();
            assert_eq!(load(&path).unwrap().len(), 2);
        }
        writer.join().unwrap();
        let db = Db::open(&path).unwrap();
        let messages: i64 = db.query_row("SELECT COUNT(*) FROM cli_messages", [], |r| r.get(0)).unwrap();
        assert_eq!(messages, 300, "no message was lost to the connections' writes");
        assert_eq!(load(&path).unwrap()[0].name, "round 149");
        let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode.to_lowercase(), "wal", "the file is in WAL mode, so readers and the one writer do not block each other");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

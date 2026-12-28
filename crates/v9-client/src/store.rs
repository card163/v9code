//! Persistence: one JSON file under `~/.v9/`, and the connections in the SQLite database beside it
//! (`conn_store`). The JSON is written atomically; tokens are stored in both, so on Unix both files are
//! readable by the owner only.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use crate::conn_store;
use crate::model::{Connection, State};

/// The one SQLite file of the program (connections and CLI monitors), named at start.
static DATABASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Names the database for the whole run. Called once, first thing, by `main`; later calls change nothing.
pub fn use_database(path: PathBuf) {
    let _ = DATABASE.set(path);
}

/// The database `main` named, if it did.
pub fn database() -> Option<&'static Path> {
    DATABASE.get().map(PathBuf::as_path)
}

/// Which file the program should use: what `V9_CLIENT_DB` says, else `client.db` beside the state file.
pub fn choose_database(from_env: Option<std::ffi::OsString>, state: &Path) -> PathBuf {
    match from_env.filter(|v| !v.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => conn_store::resolve(None, state),
    }
}

thread_local! {
    /// While the state is being written: leave the connections out (the database has them).
    static WITHOUT_CONNECTIONS: Cell<bool> = const { Cell::new(false) };
}

/// How `State::connections` is written to the JSON: as they are, or (once the database holds them) not at all.
pub fn serialize_connections<S: serde::Serializer>(list: &[Connection], serializer: S) -> Result<S::Ok, S::Error> {
    use serde::Serialize;
    if WITHOUT_CONNECTIONS.with(Cell::get) {
        <[Connection]>::serialize(&[], serializer)
    } else {
        <[Connection]>::serialize(list, serializer)
    }
}

/// What was last written to each database, so an unchanged list is not written again with every save.
static WRITTEN: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<Connection>>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Puts the connections into the database if they changed. True when the database holds them now, so that
/// the JSON may leave them out; false when it could not be written (they then stay in the JSON).
fn keep_connections(path: &Path, state: &State) -> bool {
    let db = conn_store::db_path(path);
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if written.get(&db).is_some_and(|last| *last == state.connections) {
        return true;
    }
    match conn_store::replace_all(&db, &state.connections) {
        Ok(()) => {
            written.insert(db, state.connections.clone());
            true
        }
        Err(e) => {
            eprintln!("cannot save the connections in {}: {e}", db.display());
            false
        }
    }
}

/// Serialises `state` for the JSON file.
fn encode(path: &Path, state: &State) -> std::io::Result<Vec<u8>> {
    let strip = keep_connections(path, state);
    WITHOUT_CONNECTIONS.with(|w| w.set(strip));
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other);
    WITHOUT_CONNECTIONS.with(|w| w.set(false));
    bytes
}

pub fn default_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".v9").join("state.json")
}

pub fn load(path: &Path) -> State {
    let mut state: State = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(State::fresh);
    // a start page's thread that was left empty (the app quit on it) is not a conversation
    state.threads.retain(|t| !(t.start && t.items.is_empty()));
    // the connections are in the database; those that an older version left only in the JSON are checked and
    // moved there (and the JSON stops carrying them with the next save)
    let db = conn_store::db_path(path);
    if let Some((list, taken)) = conn_store::merge_legacy(&db, &state.connections) {
        if taken > 0 {
            eprintln!("moved {taken} connection(s) from {} into {}", path.display(), db.display());
        }
        WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).insert(db, list.clone());
        state.connections = list;
    }
    if state.selected.as_ref().is_some_and(|s| state.thread(s).is_none_or(|t| !state.visible_thread(t))) {
        if state.active_bot_id().is_some() && state.selected.as_deref().and_then(|id| state.thread(id)).is_some_and(|t| t.bot_id.is_none()) {
            state.last_plain_thread = state.selected.clone();
        }
        state.selected = state.history_selection();
    }
    state
}

/// Writes are serialised, so a slow one never overtakes a newer one.
static WRITING: std::sync::Mutex<std::collections::BTreeMap<PathBuf, u64>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
static TICKET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// `ticket` orders the saves: one that arrives after a newer save was already written is dropped.
fn write(path: &Path, bytes: &[u8], ticket: u64) -> std::io::Result<()> {
    let mut writes = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let last = writes.entry(path.to_owned()).or_default();
    if ticket < *last {
        return Ok(());
    }
    *last = ticket;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

pub fn save(path: &Path, state: &State) -> std::io::Result<()> {
    let ticket = TICKET.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    write(path, &encode(path, state)?, ticket)
}

/// Serialises here (cheap next to the disk) and leaves the writing to a thread, so a save never
/// stalls a frame.
pub fn save_async(path: &Path, state: &State) -> std::io::Result<()> {
    let bytes = encode(path, state)?;
    let path = path.to_path_buf();
    let ticket = TICKET.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::thread::spawn(move || {
        if let Err(e) = write(&path, &bytes, ticket) {
            eprintln!("cannot save {}: {e}", path.display());
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Connection, Item};

    #[test]
    fn restores_window_after_restart_and_accepts_old_settings() {
        let dir = std::env::temp_dir().join(format!("v9-window-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        let mut old = serde_json::to_value(State::default()).unwrap();
        old.as_object_mut().unwrap().remove("window_size");
        old.as_object_mut().unwrap().remove("window_maximized");
        old["language"] = "zh".into();
        let mut state: State = serde_json::from_value(old).unwrap();
        assert_eq!(state.window_size, None);
        assert!(!state.window_maximized);
        state.window_size = Some([1280.0, 840.0]);
        state.window_maximized = true;
        save(&path, &state).unwrap();
        let restored = load(&path);
        assert_eq!(restored.window_size, state.window_size);
        assert!(restored.window_maximized);
        assert_eq!(restored.language, "zh");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trips_and_hides_runtime_flags() {
        let dir = std::env::temp_dir().join(format!("v9-store-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        assert_eq!(load(&path), State::fresh());
        let mut s = State::default();
        s.connections.push(Connection { id: "c".into(), name: "n".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
        let id = s.new_thread("c", None);
        s.push_user(&id, "hi");
        s.thread_mut(&id).unwrap().live = true;
        save(&path, &s).unwrap();
        let back = load(&path);
        let t = back.thread(&id).unwrap();
        assert_eq!(t.items, vec![Item::User("hi".into())]);
        assert!(!t.live && !t.busy, "runtime flags are not persisted");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_starts_fresh() {
        let dir = std::env::temp_dir().join(format!("v9-store-{}", crate::model::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), "{nope").unwrap();
        assert_eq!(load(&dir.join("state.json")), State::fresh());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `cargo test -p v9-client --release store::tests::saving_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn saving_cost() {
        let mut s = State::default();
        s.connections.push(Connection { id: "c".into(), name: "n".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
        let ids: Vec<String> = (0..20).map(|_| s.new_thread("c", None)).collect();
        for id in &ids {
            for n in 0..250 {
                s.push_user(id, &format!("question {n} {}", "x".repeat(200)));
                s.thread_mut(id).unwrap().items.push(Item::Agent(format!("answer {n} {}", "y".repeat(1800))));
            }
        }
        let time = |s: &State| {
            let t = std::time::Instant::now();
            let bytes = serde_json::to_vec(s).unwrap();
            (t.elapsed(), bytes.len())
        };
        let (cold, size) = time(&s);
        let plain = {
            let copy = s.clone(); // a copy has no cache
            time(&copy).0
        };
        // one thread streams: each save, only it is written out again
        let mut warm = Vec::new();
        for n in 0..5 {
            s.thread_mut(&ids[0]).unwrap().items.push(Item::Agent(format!("more {n}")));
            warm.push(time(&s).0);
        }
        println!("{} KB: without cache {plain:.2?}, first save {cold:.2?}, later saves {warm:.2?}", size / 1024);
    }

    fn conn(id: &str, name: &str) -> Connection {
        Connection { id: id.into(), name: name.into(), address: format!("{id}.example:9765"), token: format!("secret-{id}"), agent: String::new(), preset: None }
    }

    #[test]
    fn the_database_is_chosen_from_the_environment_or_beside_the_state_file() {
        let state = Path::new("/home/a/.v9/state.json");
        assert_eq!(choose_database(Some("/data/mine.db".into()), state), PathBuf::from("/data/mine.db"));
        assert_eq!(choose_database(Some("".into()), state), PathBuf::from("/home/a/.v9/client.db"), "empty is not a choice");
        assert_eq!(choose_database(None, state), PathBuf::from("/home/a/.v9/client.db"));
        assert_eq!(choose_database(None, Path::new("/tmp/profile-b.json")), PathBuf::from("/tmp/profile-b.db"));
    }

    #[test]
    fn connections_live_in_the_database_not_in_the_json() {
        let dir = std::env::temp_dir().join(format!("v9-conns-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        let mut state = State { connections: vec![conn("a", "Mine"), conn("b", "Other")], ..State::default() };
        save(&path, &state).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(!json.contains("secret-a") && !json.contains("Mine"), "the JSON has none of them: {json}");
        assert_eq!(conn_store::load(&dir.join("client.db")).unwrap(), state.connections);
        assert_eq!(load(&path).connections, state.connections);

        // changes and removals reach the database, and a removed one does not come back
        state.connections.remove(0);
        state.connections[0].name = "Renamed".into();
        state.connections.push(conn("c", "New"));
        save(&path, &state).unwrap();
        assert_eq!(load(&path).connections, state.connections);
        state.connections.clear();
        save(&path, &state).unwrap();
        assert!(load(&path).connections.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn connections_an_older_version_kept_in_the_json_are_moved_into_the_database() {
        let dir = std::env::temp_dir().join(format!("v9-legacy-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        std::fs::create_dir_all(&dir).unwrap();
        // an old file: connections inside, no database yet
        let old = State { connections: vec![conn("a", "From the old file"), conn("b", "Platform")], ..State::default() };
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("secret-a"));

        let mut state = load(&path);
        assert_eq!(state.connections, old.connections, "all of them are there");
        assert_eq!(conn_store::load(&dir.join("client.db")).unwrap(), old.connections, "and in the database");
        // the next save leaves them out of the JSON
        save(&path, &state).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("secret-a"));
        state = load(&path);
        assert_eq!(state.connections, old.connections);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn when_the_database_cannot_be_written_the_json_keeps_the_connections() {
        let dir = std::env::temp_dir().join(format!("v9-nodb-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        // a directory where the database file should be
        std::fs::create_dir_all(dir.join("client.db")).unwrap();
        let state = State { connections: vec![conn("a", "Kept")], ..State::default() };
        save(&path, &state).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("secret-a"), "nothing is lost");
        assert_eq!(load(&path).connections, state.connections);
        let _ = std::fs::remove_dir_all(dir);
    }
}

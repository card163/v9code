//! Persistence: one JSON file under `~/.v9/`. Written atomically; tokens are stored in it,
//! so on Unix the file is readable by the owner only.

use std::path::{Path, PathBuf};

use crate::model::State;

pub fn default_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".v9").join("state.json")
}

pub fn load(path: &Path) -> State {
    let mut state: State = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(State::fresh);
    // a start page's thread that was left empty (the app quit on it) is not a conversation
    state.threads.retain(|t| !(t.start && t.items.is_empty()));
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
    write(path, &serde_json::to_vec(state).map_err(std::io::Error::other)?, ticket)
}

/// Serialises here (cheap next to the disk) and leaves the writing to a thread, so a save never
/// stalls a frame.
pub fn save_async(path: &Path, state: &State) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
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
}

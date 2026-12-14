//! Persistence: one JSON file under `~/.v9/`. Written atomically; tokens are stored in it,
//! so on Unix the file is readable by the owner only.

use std::path::{Path, PathBuf};

use crate::model::State;

pub fn default_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".v9").join("state.json")
}

pub fn load(path: &Path) -> State {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(path: &Path, state: &State) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Connection, Item};

    #[test]
    fn round_trips_and_hides_runtime_flags() {
        let dir = std::env::temp_dir().join(format!("v9-store-{}", crate::model::new_id()));
        let path = dir.join("state.json");
        assert_eq!(load(&path), State::default());
        let mut s = State::default();
        s.connections.push(Connection { id: "c".into(), name: "n".into(), address: "h:1".into(), token: "t".into(), agent: String::new() });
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
        assert_eq!(load(&dir.join("state.json")), State::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}

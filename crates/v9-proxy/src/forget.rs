//! Deleting a thread on the client deletes what the agents here kept of it: `v9/forget_session`
//! names the ACP session, and the proxy removes that session's transcript (Claude keeps
//! `~/.claude/projects/<project>/<id>.jsonl` and a folder `<id>/`, Codex keeps
//! `~/.codex/sessions/Y/M/D/rollout-<time>-<id>.jsonl`). The agent is stopped first, so it cannot
//! write the file again. Only files whose name holds the whole id are touched.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

pub const METHOD: &str = "v9/forget_session";

/// A session id is a UUID; anything else (a path, a wildcard) is refused.
pub fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The session id of a `v9/forget_session` request line, with the request id.
pub fn request(line: &str) -> Option<(Value, String)> {
    if !line.contains(METHOD) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["method"] != json!(METHOD) {
        return None;
    }
    Some((v["id"].clone(), v["params"]["sessionId"].as_str().unwrap_or("").to_string()))
}

pub fn reply(id: Value, removed: Result<usize, String>) -> String {
    match removed {
        Ok(n) => json!({"jsonrpc": "2.0", "id": id, "result": {"removed": n}}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e}}),
    }
    .to_string()
}

/// Removes the records of the session under `home`; returns how many files and folders went.
pub fn forget(home: &Path, id: &str) -> Result<usize, String> {
    if !valid_id(id) {
        return Err("bad session id".into());
    }
    let mut removed = 0;
    // Claude: one folder per project, holding <id>.jsonl and a folder <id>/ (sub-agents, tool results)
    if let Ok(projects) = std::fs::read_dir(home.join(".claude/projects")) {
        for project in projects.flatten() {
            removed += remove(&project.path().join(format!("{id}.jsonl")));
            removed += remove(&project.path().join(id));
        }
    }
    // Claude's per-session side data
    for dir in [".claude/file-history", ".claude/session-env", ".claude/todos"] {
        removed += remove(&home.join(dir).join(id));
    }
    // Codex: dated folders, the id ends the file name
    removed += sweep_codex(&home.join(".codex/sessions"), id, 0);
    // Codex's lock and shell snapshots of the session: <id>.lock, <id>.<number>.sh
    removed += remove(&home.join(".codex/thread-writer-locks").join(format!("{id}.lock")));
    if let Ok(snaps) = std::fs::read_dir(home.join(".codex/shell_snapshots")) {
        let prefix = format!("{id}.");
        for e in snaps.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                removed += remove(&e.path());
            }
        }
    }
    Ok(removed)
}

fn sweep_codex(dir: &Path, id: &str, depth: u32) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let suffix = format!("-{id}.jsonl");
    let mut removed = 0;
    for e in entries.flatten() {
        let path = e.path();
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && depth < 4 {
            removed += sweep_codex(&path, id, depth + 1);
        } else if !is_dir && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-") && n.to_string_lossy().ends_with(&suffix)) {
            removed += remove(&path);
        }
    }
    removed
}

/// Removes a file or a folder (never following a link); 1 when something went.
fn remove(path: &PathBuf) -> usize {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    let done = if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    usize::from(done.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    #[test]
    fn removes_only_the_named_session() {
        let home = std::env::temp_dir().join(format!("v9-forget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let id = "6d4295fe-194e-4093-aae3-8cf6ec0f7021";
        let other = "11111111-194e-4093-aae3-8cf6ec0f7021";
        touch(&home.join(format!(".claude/projects/-w/{id}.jsonl")));
        touch(&home.join(format!(".claude/projects/-w/{id}/sub/a.json")));
        touch(&home.join(format!(".claude/projects/-w/{other}.jsonl")));
        touch(&home.join(format!(".codex/sessions/2026/12/22/rollout-2026-12-22T10-00-00-{id}.jsonl")));
        touch(&home.join(format!(".codex/sessions/2026/12/22/rollout-2026-12-22T10-00-00-{other}.jsonl")));
        touch(&home.join(format!(".codex/thread-writer-locks/{id}.lock")));
        touch(&home.join(format!(".codex/shell_snapshots/{id}.1797951118254120499.sh")));
        touch(&home.join(format!(".codex/shell_snapshots/{other}.1.sh")));
        assert_eq!(forget(&home, id), Ok(5));
        assert!(home.join(format!(".codex/shell_snapshots/{other}.1.sh")).exists());
        assert!(!home.join(format!(".claude/projects/-w/{id}.jsonl")).exists());
        assert!(home.join(format!(".claude/projects/-w/{other}.jsonl")).exists());
        assert!(home.join(format!(".codex/sessions/2026/12/22/rollout-2026-12-22T10-00-00-{other}.jsonl")).exists());
        assert_eq!(forget(&home, id), Ok(0));
        assert!(forget(&home, "../..").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn parses_the_request() {
        let line = r#"{"jsonrpc":"2.0","id":7,"method":"v9/forget_session","params":{"sessionId":"abc-12345"}}"#;
        assert_eq!(request(line), Some((json!(7), "abc-12345".to_string())));
        assert_eq!(request(r#"{"id":1,"method":"session/prompt"}"#), None);
    }
}

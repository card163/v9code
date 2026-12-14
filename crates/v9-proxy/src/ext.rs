//! V9's ACP extension methods, answered by the proxy itself (they never reach the agent).
//! They work on the session's working directory, which only the proxy's machine can see.
//!
//! | method | params | result |
//! |---|---|---|
//! | `_v9/checkpoints` | `sessionId` | `{checkpoints: [{id, label, time}]}` oldest first |
//! | `_v9/checkpoint/create` | `sessionId`, `label?` | `{checkpoint}` |
//! | `_v9/diff` | `sessionId`, `from?` (id or `head`), `to?` (id or `worktree`) | `{files, patch}` |
//! | `_v9/restore` | `sessionId`, `checkpoint` | `{restored, removed, safety}` |
//! | `_v9/fs/list` | `path?` (default: the home directory), `hidden?` | `{path, parent, home, dirs: [name]}` |
//!
//! `_v9/fs/list` needs no session: the client uses it to browse for a project folder before one exists.
//!
//! Before every `session/prompt` the proxy also takes a checkpoint on its own and tells the
//! client with a `_v9/checkpoint_created` notification.

use std::path::Path;

use serde_json::{json, Value};
use v9_core::rpc::RpcError;

use crate::git;

pub const CHECKPOINT_CREATED: &str = "_v9/checkpoint_created";

pub fn is_ext(method: &str) -> bool {
    method.starts_with("_v9/")
}

/// `cwd` is the working directory of the session named in `params`, if the proxy knows it.
pub async fn handle(method: &str, params: &Value, cwd: Option<&str>) -> Result<Value, RpcError> {
    if method == "_v9/fs/list" {
        return list_dirs(params["path"].as_str(), params["hidden"].as_bool().unwrap_or(false)).await;
    }
    let session = params["sessionId"].as_str().unwrap_or("");
    let cwd = cwd.ok_or_else(|| RpcError::new(-32602, "unknown session"))?;
    let cwd = Path::new(cwd);
    let fail = |e: String| RpcError::internal(e);
    match method {
        "_v9/checkpoints" => {
            let list = git::list(cwd, session).await.map_err(fail)?;
            Ok(json!({"checkpoints": list}))
        }
        "_v9/checkpoint/create" => {
            let label = params["label"].as_str().unwrap_or("Checkpoint");
            let cp = git::create(cwd, session, label).await.map_err(fail)?;
            Ok(json!({"checkpoint": cp}))
        }
        "_v9/diff" => {
            let from = params["from"].as_str().unwrap_or("head");
            let to = params["to"].as_str();
            let d = git::diff(cwd, from, to).await.map_err(fail)?;
            Ok(json!({"files": d.files, "patch": d.patch}))
        }
        "_v9/restore" => {
            let id = params["checkpoint"].as_str().ok_or_else(|| RpcError::new(-32602, "checkpoint is required"))?;
            let r = git::restore(cwd, session, id).await.map_err(fail)?;
            Ok(json!({"restored": r.restored, "removed": r.removed, "safety": r.safety}))
        }
        other => Err(RpcError::method_not_found(other)),
    }
}

/// The sub-directories of `path` (the home directory when none is given), sorted, with the parent
/// so the client can walk up. Files are left out: only folders can be projects.
async fn list_dirs(path: Option<&str>, hidden: bool) -> Result<Value, RpcError> {
    let home = std::env::var("HOME").ok().filter(|h| Path::new(h).is_dir()).unwrap_or_else(|| "/".to_string());
    let want = path.filter(|p| !p.trim().is_empty()).unwrap_or(&home).to_string();
    tokio::task::spawn_blocking(move || {
        let dir = std::fs::canonicalize(&want).map_err(|e| RpcError::new(-32602, format!("{want}: {e}")))?;
        if !dir.is_dir() {
            return Err(RpcError::new(-32602, format!("{want} is not a folder")));
        }
        let mut dirs: Vec<String> = std::fs::read_dir(&dir)
            .map_err(|e| RpcError::new(-32602, format!("{}: {e}", dir.display())))?
            .filter_map(|e| e.ok())
            // a symlink to a folder counts: `is_dir` follows it
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| hidden || !n.starts_with('.'))
            .collect();
        dirs.sort_by_key(|n| n.to_lowercase());
        dirs.truncate(5000);
        let parent = dir.parent().map(|p| p.to_string_lossy().into_owned());
        Ok(json!({"path": dir.to_string_lossy(), "parent": parent, "home": home, "dirs": dirs}))
    })
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lists_folders_only_sorted_and_hides_dot_folders() {
        let root = std::env::temp_dir().join(format!("v9-fs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["beta", "Alpha", ".hidden", "gamma/inner"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("file.txt"), "x").unwrap();
        let root_s = root.to_string_lossy().to_string();
        let r = handle("_v9/fs/list", &json!({"path": root_s}), None).await.unwrap();
        assert_eq!(r["dirs"], json!(["Alpha", "beta", "gamma"]));
        assert_eq!(r["parent"].as_str().unwrap(), std::fs::canonicalize(&root).unwrap().parent().unwrap().to_string_lossy());
        let all = handle("_v9/fs/list", &json!({"path": root_s, "hidden": true}), None).await.unwrap();
        assert_eq!(all["dirs"].as_array().unwrap().len(), 4);
        let inner = handle("_v9/fs/list", &json!({"path": format!("{root_s}/gamma")}), None).await.unwrap();
        assert_eq!(inner["dirs"], json!(["inner"]));
        assert!(handle("_v9/fs/list", &json!({"path": format!("{root_s}/file.txt")}), None).await.is_err());
        assert!(handle("_v9/fs/list", &json!({"path": format!("{root_s}/nope")}), None).await.is_err());
        assert!(handle("_v9/fs/list", &json!({}), None).await.unwrap()["path"].is_string(), "defaults to home");
        let _ = std::fs::remove_dir_all(&root);
    }
}

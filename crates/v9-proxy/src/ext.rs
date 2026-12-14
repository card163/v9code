//! V9's ACP extension methods, answered by the proxy itself (they never reach the agent).
//! They work on the session's working directory, which only the proxy's machine can see.
//!
//! | method | params | result |
//! |---|---|---|
//! | `_v9/checkpoints` | `sessionId` | `{checkpoints: [{id, label, time}]}` oldest first |
//! | `_v9/checkpoint/create` | `sessionId`, `label?` | `{checkpoint}` |
//! | `_v9/diff` | `sessionId`, `from?` (id or `head`), `to?` (id or `worktree`) | `{files, patch}` |
//! | `_v9/restore` | `sessionId`, `checkpoint` | `{restored, removed, safety}` |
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

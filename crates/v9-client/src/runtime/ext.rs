//! Work on the project on this computer that threads ask for: checkpoints, diffs, restores, shells, fetched files.

use super::*;

pub(super) fn checkpoint_row(c: &git::Checkpoint) -> CheckpointRow {
    CheckpointRow { id: c.id.clone(), label: c.label.clone(), time: c.time }
}

/// Asks the proxy for a file of the agent's computer and keeps it under the cache folder, where
/// the system can open it; returns the local path.
/// Where the copy of a file of the agent's computer is kept on this computer.
pub fn fetched_copy(thread: &str, path: &str) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (thread, path).hash(&mut h);
    Some(dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("v9code").join("fetched").join(format!("{:016x}", h.finish())).join(name))
}

pub(super) async fn fetch_file(client: &AcpClient, thread: &str, path: &str) -> Result<String, String> {
    let file = fetched_copy(thread, path).ok_or("no file name")?;
    let dir = file.parent().ok_or("no folder")?.to_path_buf();
    // the proxy deletes what it handed out after a while: a copy kept here is all that is left of it
    if file.is_file() {
        return Ok(file.to_string_lossy().into_owned());
    }
    let r = client.request("v9/fetch_file", json!({"path": path})).await.map_err(|e| e.message)?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().ok_or("no data")?).map_err(|e| e.to_string())?;
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    // written aside and renamed, so a half-written file is never taken for the copy
    let part = file.with_extension("part");
    tokio::fs::write(&part, bytes).await.map_err(|e| e.to_string())?;
    tokio::fs::rename(&part, &file).await.map_err(|e| e.to_string())?;
    Ok(file.to_string_lossy().into_owned())
}

const NO_PROJECT: &str = "Pick a project folder first: changes and checkpoints work on a folder on this computer.";

/// Everything that works on the project on this computer: checkpoints, diffs and the shell in
/// the panel. Failures become events too, so the UI can show them.
pub(super) async fn run_ext(cmd: Cmd, client: AcpClient, session: String, thread: String, root: Option<std::path::PathBuf>, shells: Arc<Shells>, emit: Emit) {
    match cmd {
        Cmd::TermOpen { cols, rows, .. } => {
            // without a project the shell starts in the home folder
            let dir = root.clone().or_else(dirs::home_dir).unwrap_or_else(|| "/".into());
            match shells.open(&thread, &dir, cols, rows, emit.clone()) {
                Ok(id) => emit.event(Event::TermOpened { thread, id, rows, cols, name: None }),
                Err(error) => emit.event(Event::TermFailed { thread, error }),
            }
        }
        Cmd::Fetch { path, .. } => {
            let result = fetch_file(&client, &thread, &path).await;
            emit.event(Event::Fetched { thread, path, result });
        }
        Cmd::TermInput { id, data, .. } => shells.input(&id, &data),
        Cmd::TermResize { id, cols, rows, .. } => shells.resize(&id, cols, rows),
        Cmd::TermClose { id, .. } => shells.close(&id),
        Cmd::SetChoice { kind, via, value, .. } => {
            let (method, params) = acp::set_choice_request(&session, kind, &via, &value);
            match client.request(method, params).await {
                Ok(result) => {
                    // a config option answers with the whole new state; the older methods answer nothing
                    let choices = acp::parse_choices(&result);
                    if choices.is_empty() {
                        emit.event(Event::ChoiceSet { thread, kind, value });
                    } else {
                        emit.event(Event::Choices { thread, choices });
                    }
                }
                Err(e) => emit.event(Event::ChoiceFailed { thread, error: format!("Could not change that setting: {}", e.message) }),
            }
        }
        Cmd::Checkpoints { .. } => {
            if let Some(root) = &root {
                if let Ok(list) = git::list(root, &session).await {
                    emit.event(Event::Checkpoints { thread, list: list.iter().map(checkpoint_row).collect() });
                }
            }
        }
        Cmd::CreateCheckpoint { label, .. } => {
            if let Some(root) = &root {
                if let Ok(c) = git::create(root, &session, &label).await {
                    emit.event(Event::CheckpointCreated { thread, checkpoint: checkpoint_row(&c) });
                }
            }
        }
        Cmd::Diff { from, to, .. } => {
            let result = match &root {
                None => Err(NO_PROJECT.to_string()),
                Some(root) => git::diff(root, &from.unwrap_or_else(|| "head".into()), to.as_deref()).await.map(|d| DiffState {
                    files: d.files.iter().map(|f| FileRow { path: f.path.clone(), status: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect(),
                    patch: parse_patch(&d.patch),
                }),
            };
            emit.event(Event::Diff { thread, result });
        }
        Cmd::Restore { checkpoint, .. } => {
            let result = match &root {
                None => Err(NO_PROJECT.to_string()),
                Some(root) => git::restore(root, &session, &checkpoint).await.map(|r| format!("Restored {} file(s), removed {}. A safety checkpoint was taken first.", r.restored, r.removed)),
            };
            let ok = result.is_ok();
            emit.event(Event::Restored { thread: thread.clone(), result });
            if let (true, Some(root)) = (ok, &root) {
                if let Ok(list) = git::list(root, &session).await {
                    emit.event(Event::Checkpoints { thread, list: list.iter().map(checkpoint_row).collect() });
                }
            }
        }
        _ => {}
    }
}

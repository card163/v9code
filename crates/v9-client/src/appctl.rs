//! The app as a tool of the agent (`v9/app`, reached through the proxy's `app` tool): a table of
//! named operations, each with a risk level, that the window carries out for an agent. Adding a
//! capability for agents means adding one row to [`OPS`] and one arm to the window's
//! `run_agent_op`; the agent finds it through `op: "list"`, so the proxy needs no change.
//! Off unless the user turns it on in Settings.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use v9_core::rpc::RpcError;

use crate::model::Event;
use crate::runtime::Emit;

/// Bumped when an operation changes its meaning; `list` reports it.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Risk {
    /// Only looks.
    Read,
    /// Moves around the window; nothing is changed or sent.
    Ui,
    /// Starts work: another agent turn runs, and takes quota.
    Act,
}

pub struct Op {
    pub name: &'static str,
    pub about: &'static str,
    pub args: &'static str,
    pub risk: Risk,
}

pub const OPS: [Op; 9] = [
    Op { name: "list", about: "The operations this app offers an agent", args: "{}", risk: Risk::Read },
    Op { name: "state", about: "The thread on screen, the open panes, the project folder, the threads and the open files", args: "{}", risk: Risk::Read },
    Op { name: "open_pane", about: "Show a side pane and bring it to the front", args: "{pane: changes | terminal | browser | simulator}", risk: Risk::Ui },
    Op { name: "close_pane", about: "Close a side pane", args: "{pane: changes | terminal | browser | simulator}", risk: Risk::Ui },
    Op { name: "select_thread", about: "Show another thread (conversation)", args: "{id}", risk: Risk::Ui },
    Op { name: "open_file", about: "Open a file of the project in the code editor", args: "{path: absolute or relative to the project folder}", risk: Risk::Ui },
    Op { name: "prefill_prompt", about: "Put text into the message box without sending it; the user decides whether to send", args: "{text, append?: bool}", risk: Risk::Ui },
    Op { name: "spawn_thread", about: "Open a sub-thread for part of a big task: a new thread in the same project, listed under this one, that works on the prompt by itself. Returns its id at once; open several to work in parallel, then read each with thread_status. A sub-thread cannot open sub-threads, and at most 5 can run at a time", args: "{prompt: what the sub-thread must do, with all the context it needs (it does not see this conversation), title?: short name, agent?: the name of another agent (see \"agents\" in op state) to run it on; default: the same agent as this thread}", risk: Risk::Act },
    Op { name: "thread_status", about: "How a sub-thread you opened is doing: busy while it works, then its reply. Poll until busy is false", args: "{id}", risk: Risk::Read },
];

pub fn list() -> Value {
    let ops: Vec<Value> = OPS.iter().map(|o| json!({"op": o.name, "about": o.about, "args": o.args, "risk": format!("{:?}", o.risk).to_lowercase()})).collect();
    json!({"version": VERSION, "ops": ops})
}

type Reply = oneshot::Sender<Result<Value, String>>;
static PENDING: Mutex<Option<HashMap<u64, Reply>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Called by the window with the outcome of an `Event::AgentUi`.
pub fn reply(id: u64, result: Result<Value, String>) {
    if let Some(tx) = PENDING.lock().unwrap().as_mut().and_then(|m| m.remove(&id)) {
        let _ = tx.send(result);
    }
}

fn text(v: &Value) -> Value {
    json!({"text": serde_json::to_string_pretty(v).unwrap_or_default()})
}

/// Handles one `v9/app` request. Operations that touch the window are handed to it as an event.
pub(crate) async fn call(emit: &Emit, thread: &str, params: &Value) -> Result<Value, RpcError> {
    call_if(crate::local::agent_app(), emit, thread, params).await
}

pub(crate) async fn call_if(allowed: bool, emit: &Emit, thread: &str, params: &Value) -> Result<Value, RpcError> {
    if !allowed {
        return Err(RpcError::internal("the user has not allowed agents to operate the app (Settings > Agents)"));
    }
    let op = params["op"].as_str().unwrap_or("");
    if op == "list" {
        return Ok(text(&list()));
    }
    if !OPS.iter().any(|o| o.name == op) {
        return Err(RpcError::internal(format!("unknown operation {op:?}: call op \"list\" to see them")));
    }
    let args = if params["args"].is_object() { params["args"].clone() } else { json!({}) };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    PENDING.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, tx);
    emit.event(Event::AgentUi { thread: thread.to_string(), id, op: op.to_string(), args });
    match tokio::time::timeout(Duration::from_secs(15), rx).await {
        Ok(Ok(Ok(v))) => Ok(text(&v)),
        Ok(Ok(Err(e))) => Err(RpcError::internal(e)),
        Ok(Err(_)) => Err(RpcError::internal("the window did not answer")),
        Err(_) => {
            PENDING.lock().unwrap().as_mut().map(|m| m.remove(&id));
            Err(RpcError::internal("the window did not answer in time"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_operation_is_listed_once() {
        let l = list();
        let names: Vec<&str> = l["ops"].as_array().unwrap().iter().map(|o| o["op"].as_str().unwrap()).collect();
        assert_eq!(names.len(), OPS.len());
        assert!(names.contains(&"state") && names.contains(&"prefill_prompt") && names.contains(&"spawn_thread"));
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
    }
}

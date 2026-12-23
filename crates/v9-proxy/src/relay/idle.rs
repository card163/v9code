//! Keep only the ACP setup needed to restart one local session. Never retain prompts.
use super::*;
use std::collections::{HashMap, HashSet};
use tokio::process::Child;

pub(super) struct Running {
    pub lines: Lines,
    pub child: Option<Child>,
}

impl Running {
    /// Ends the agent now and everything it started (its helpers, the commands it ran), then waits for it.
    pub async fn stop(mut self) {
        if let Some(mut child) = self.child.take() {
            kill_group(&child);
            let _ = child.kill().await;
        }
    }
}

/// An agent that is dropped (the session ended, or its task was cancelled) takes its whole process group with
/// it: dropping the child alone would end the adapter and leave what it started running.
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &self.child {
            kill_group(child);
        }
    }
}

/// SIGKILL to the agent's process group (`spawn_stdio` made one for it). Signal before the child is
/// reaped: the unreaped group leader's PID cannot be reused, so the signal cannot reach anyone else.
fn kill_group(child: &Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: spawn_stdio created a new process group with this child's PID.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = child;
}

enum Request {
    Init(String),
    Open(Value),
    Setting(String, String),
    Other,
}

#[derive(Default)]
pub(super) struct Idle {
    disabled: bool,
    init: Option<String>,
    session: Option<Value>,
    pending: HashMap<String, Request>,
    callbacks: HashSet<String>,
    tools: HashSet<String>,
    settings: Vec<(String, String)>,
}

fn restore_method(init: &Value) -> Option<&'static str> {
    let caps = &init["agentCapabilities"];
    if caps["sessionCapabilities"]["resume"].is_object()
        || caps["sessionCapabilities"]["resume"] == true
    {
        Some("session/resume")
    } else if caps["loadSession"] == true {
        Some("session/load")
    } else {
        None
    }
}

impl Idle {
    pub fn ready(&self) -> bool {
        !self.disabled
            && self.init.is_some()
            && self.session.is_some()
            && self.pending.is_empty()
            && self.callbacks.is_empty()
            && self.tools.is_empty()
    }

    fn disable(&mut self) {
        *self = Self {
            disabled: true,
            ..Default::default()
        };
    }

    pub fn client(&mut self, line: &str) {
        if self.disabled {
            return;
        }
        // Skip prompt bodies, including potentially large inline images.
        #[derive(serde::Deserialize)]
        struct Header {
            id: Option<Value>,
            method: Option<String>,
        }
        let Ok(h) = serde_json::from_str::<Header>(line) else {
            return self.disable();
        };
        let Some(id) = h.id else { return };
        let key = id.to_string();
        let Some(method) = h.method else {
            self.callbacks.remove(&key);
            return;
        };
        if self.pending.len() >= 256 || key.len() > 1024 || self.pending.contains_key(&key) {
            return self.disable();
        }
        let req = match method.as_str() {
            "initialize" if self.init.is_none() && line.len() <= 65536 => {
                Request::Init(line.into())
            }
            "session/new" | "session/load" | "session/resume" | "session/fork" => {
                if self.session.is_some()
                    || line.len() > 262144
                    || self.pending.values().any(|r| matches!(r, Request::Open(_)))
                {
                    return self.disable();
                }
                let Ok(mut v) = serde_json::from_str::<Value>(line) else {
                    return self.disable();
                };
                if !v["params"].is_object() {
                    return self.disable();
                }
                if method == "session/fork" || method == "session/new" {
                    v["params"].as_object_mut().unwrap().remove("sessionId");
                }
                Request::Open(v["params"].take())
            }
            "session/set_model" | "session/set_mode" | "session/set_config_option"
                if line.len() <= 8192 =>
            {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    return self.disable();
                };
                let name = format!("{}:{}", method, v["params"]["configId"]);
                Request::Setting(name, line.into())
            }
            "session/prompt" | "session/list" => Request::Other,
            // Unknown stateful extensions may not survive a restart.
            _ => return self.disable(),
        };
        self.pending.insert(key, req);
    }

    pub fn agent(&mut self, v: &Value) {
        if self.disabled {
            return;
        }
        if v["method"] == "session/update" {
            let update = &v["params"]["update"];
            if matches!(
                update["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            ) {
                let Some(tool) = update["toolCallId"].as_str() else {
                    return self.disable();
                };
                match update["status"].as_str() {
                    Some("completed" | "failed" | "cancelled") => {
                        self.tools.remove(tool);
                    }
                    Some("pending" | "in_progress") | None
                        if update["sessionUpdate"] == "tool_call"
                            || !update["status"].is_null() =>
                    {
                        if self.tools.len() >= 256 || tool.len() > 1024 {
                            return self.disable();
                        }
                        self.tools.insert(tool.to_owned());
                    }
                    _ => {}
                }
            }
        }
        let Some(id) = v.get("id") else { return };
        let key = id.to_string();
        if v.get("method").is_some() {
            if self.callbacks.len() >= 256 || key.len() > 1024 {
                return self.disable();
            }
            self.callbacks.insert(key);
            return;
        }
        let Some(req) = self.pending.remove(&key) else {
            return;
        };
        let Some(result) = v.get("result") else {
            return;
        };
        match req {
            Request::Init(line) if restore_method(result).is_some() => self.init = Some(line),
            Request::Open(mut params) => {
                let Some(id) = result["sessionId"]
                    .as_str()
                    .or_else(|| params["sessionId"].as_str())
                else {
                    return self.disable();
                };
                if id.is_empty() || id.len() > 4096 || !params.is_object() {
                    return self.disable();
                }
                params["sessionId"] = json!(id);
                self.session = Some(params);
            }
            Request::Setting(name, line) => {
                self.settings.retain(|(n, _)| n != &name);
                if self.settings.len() >= 32 {
                    return self.disable();
                }
                self.settings.push((name, line));
            }
            _ => {}
        }
    }

    pub async fn restore(&self, lines: &mut Lines) -> Result<(), &'static str> {
        let init = exchange(lines, self.init.clone().ok_or("missing initialization")?).await?;
        let method = restore_method(&init).ok_or("agent no longer supports restoring sessions")?;
        let params = self.session.as_ref().ok_or("missing session")?;
        let request = json!({"jsonrpc":"2.0","id":"v9-wake","method":method,"params":params});
        let result = exchange(lines, request.to_string()).await?;
        if result
            .get("sessionId")
            .is_some_and(|id| id != &params["sessionId"])
        {
            return Err("agent returned a different session");
        }
        for (_, line) in &self.settings {
            exchange(lines, line.clone()).await?;
        }
        Ok(())
    }
}

// Consume replayed session/load history locally. The client already displayed it.
async fn exchange(lines: &mut Lines, line: String) -> Result<Value, &'static str> {
    let request: Value = serde_json::from_str(&line).map_err(|_| "invalid setup request")?;
    lines
        .tx
        .forward(line)
        .await
        .map_err(|_| "agent input closed")?;
    while let Some(reply) = lines.rx.recv().await {
        let mut v: Value = serde_json::from_str(&reply).map_err(|_| "invalid agent response")?;
        if v.get("id").is_none() && v.get("method").is_some() {
            continue;
        }
        if v.get("method").is_some()
            || v["id"] != request["id"]
            || v.get("result").is_none()
            || v.get("error").is_some()
        {
            return Err("agent rejected session restoration or requires interaction");
        }
        return Ok(v["result"].take());
    }
    Err("agent exited during restoration")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active() -> Idle {
        let mut state = Idle::default();
        state.client(r#"{"id":1,"method":"initialize"}"#);
        state.agent(&json!({"id":1,"result":{"agentCapabilities":{"loadSession":true}}}));
        state.client(r#"{"id":2,"method":"session/new","params":{"cwd":"/tmp"}}"#);
        state.agent(&json!({"id":2,"result":{"sessionId":"old"}}));
        assert!(state.ready());
        state
    }

    #[test]
    fn permission_and_tool_must_both_finish() {
        let mut state = active();
        state.agent(&json!({"method":"session/request_permission","id":3}));
        assert!(!state.ready());
        state.agent(&json!({"method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"t","status":"in_progress"}}}));
        state.client(r#"{"id":3,"result":{}}"#);
        assert!(!state.ready());
        state.agent(&json!({"method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed"}}}));
        assert!(state.ready());
    }

    #[test]
    fn sharing_an_agent_disables_recycling() {
        let mut state = active();
        state.client(r#"{"id":3,"method":"session/new","params":{"cwd":"/tmp"}}"#);
        state.agent(&json!({"id":3,"result":{"sessionId":"another"}}));
        assert!(!state.ready());
    }
}

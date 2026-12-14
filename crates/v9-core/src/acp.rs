//! The slice of ACP that V9 needs: building requests and reading what agents send.

use serde_json::{json, Value};

pub const PROTOCOL_VERSION: u32 = 1;

pub fn initialize_params(name: &str, version: &str) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": name, "title": name, "version": version},
    })
}

pub fn new_session_params(cwd: &str, mcp_servers: Vec<Value>) -> Value {
    json!({"cwd": cwd, "mcpServers": mcp_servers})
}

pub fn prompt_params(session_id: &str, text: &str) -> Value {
    json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]})
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolCall {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanEntry {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    AgentText(String),
    AgentThought(String),
    UserText(String),
    ToolCall(ToolCall),
    /// Only the fields that changed are set.
    ToolCallUpdate { id: String, title: Option<String>, status: Option<String>, text: Option<String> },
    Plan(Vec<PlanEntry>),
    Commands(Vec<(String, String)>),
    Other(String),
}

/// Reads the params of a `session/update` notification into `(session id, update)`.
pub fn parse_update(params: &Value) -> Option<(String, Update)> {
    let session = params.get("sessionId")?.as_str()?.to_string();
    let u = params.get("update")?;
    let kind = u.get("sessionUpdate")?.as_str()?;
    let text = |v: &Value| content_text(v.get("content").unwrap_or(&Value::Null));
    let update = match kind {
        "agent_message_chunk" => Update::AgentText(text(u)),
        "agent_thought_chunk" => Update::AgentThought(text(u)),
        "user_message_chunk" => Update::UserText(text(u)),
        "tool_call" => Update::ToolCall(ToolCall {
            id: str_field(u, "toolCallId"),
            title: str_field(u, "title"),
            kind: str_field(u, "kind"),
            status: str_field(u, "status"),
            text: text(u),
        }),
        "tool_call_update" => Update::ToolCallUpdate {
            id: str_field(u, "toolCallId"),
            title: opt_str(u, "title"),
            status: opt_str(u, "status"),
            text: u.get("content").map(|c| content_text(c)).filter(|t| !t.is_empty()),
        },
        "plan" => Update::Plan(
            u.get("entries")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|e| PlanEntry { content: str_field(e, "content"), status: str_field(e, "status") })
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "available_commands_update" => Update::Commands(
            u.get("availableCommands")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|c| (str_field(c, "name"), str_field(c, "description"))).collect())
                .unwrap_or_default(),
        ),
        other => Update::Other(other.to_string()),
    };
    Some((session, update))
}

fn str_field(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn opt_str(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

/// Flattens ACP content (a block, or a list of tool-call content items) to text.
pub fn content_text(v: &Value) -> String {
    match v {
        Value::Array(items) => items.iter().map(content_text).collect::<Vec<_>>().join("\n"),
        Value::Object(o) => match o.get("type").and_then(Value::as_str) {
            Some("text") => o.get("text").and_then(Value::as_str).unwrap_or_default().to_string(),
            Some("content") => content_text(o.get("content").unwrap_or(&Value::Null)),
            Some("diff") => format!(
                "diff {}\n{}",
                o.get("path").and_then(Value::as_str).unwrap_or(""),
                o.get("newText").and_then(Value::as_str).unwrap_or("")
            ),
            Some("terminal") => format!(
                "terminal {}",
                o.get("terminalId").and_then(Value::as_str).unwrap_or("")
            ),
            Some("resource_link") => o.get("uri").and_then(Value::as_str).unwrap_or_default().to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermOption {
    pub id: String,
    pub name: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub session_id: String,
    pub tool: ToolCall,
    pub options: Vec<PermOption>,
}

pub fn parse_permission(params: &Value) -> Option<PermissionRequest> {
    let tool = params.get("toolCall")?;
    Some(PermissionRequest {
        session_id: str_field(params, "sessionId"),
        tool: ToolCall {
            id: str_field(tool, "toolCallId"),
            title: str_field(tool, "title"),
            kind: str_field(tool, "kind"),
            status: str_field(tool, "status"),
            text: tool.get("content").map(content_text).unwrap_or_default(),
        },
        options: params
            .get("options")?
            .as_array()?
            .iter()
            .map(|o| PermOption {
                id: str_field(o, "optionId"),
                name: str_field(o, "name"),
                kind: str_field(o, "kind"),
            })
            .collect(),
    })
}

pub fn permission_selected(option_id: &str) -> Value {
    json!({"outcome": {"outcome": "selected", "optionId": option_id}})
}

pub fn permission_cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

/// The id of the first option of one of `kinds`, if any.
pub fn pick_option<'a>(options: &'a [PermOption], kinds: &[&str]) -> Option<&'a PermOption> {
    kinds.iter().find_map(|k| options.iter().find(|o| o.kind == *k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_message_and_tool_updates() {
        let chunk = json!({"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}});
        assert_eq!(parse_update(&chunk), Some(("s".into(), Update::AgentText("hi".into()))));
        let call = json!({"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read","kind":"read","status":"pending"}});
        let Some((_, Update::ToolCall(c))) = parse_update(&call) else { panic!() };
        assert_eq!((c.id.as_str(), c.title.as_str(), c.status.as_str()), ("t1", "Read", "pending"));
        let upd = json!({"sessionId":"s","update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"ok"}}]}});
        let Some((_, Update::ToolCallUpdate { status, text, title, .. })) = parse_update(&upd) else { panic!() };
        assert_eq!((status.as_deref(), text.as_deref(), title), (Some("completed"), Some("ok"), None));
        assert!(parse_update(&json!({"update": {}})).is_none());
    }

    #[test]
    fn reads_plans_and_commands() {
        let plan = json!({"sessionId":"s","update":{"sessionUpdate":"plan","entries":[{"content":"a","status":"pending"}]}});
        assert!(matches!(parse_update(&plan), Some((_, Update::Plan(p))) if p.len() == 1));
        let cmds = json!({"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"x","description":"d"}]}});
        assert!(matches!(parse_update(&cmds), Some((_, Update::Commands(c))) if c == vec![("x".to_string(), "d".to_string())]));
    }

    #[test]
    fn permission_requests() {
        let p = json!({"sessionId":"s","toolCall":{"toolCallId":"t","title":"Run ls"},"options":[
            {"optionId":"a","name":"Allow","kind":"allow_once"},{"optionId":"r","name":"Reject","kind":"reject_once"}]});
        let req = parse_permission(&p).unwrap();
        assert_eq!(req.tool.title, "Run ls");
        assert_eq!(pick_option(&req.options, &["reject_always", "reject_once"]).unwrap().id, "r");
        assert_eq!(permission_selected("a")["outcome"]["optionId"], "a");
        assert_eq!(permission_cancelled()["outcome"]["outcome"], "cancelled");
    }
}

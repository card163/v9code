//! The slice of ACP that V9 needs: building requests and reading what agents send.

use serde_json::{json, Value};

pub const PROTOCOL_VERSION: u32 = 1;

/// A client with no workspace of its own: the agent keeps to its own machine.
pub fn initialize_params(name: &str, version: &str) -> Value {
    initialize_params_with(name, version, false)
}

/// `workspace`: the client holds the project, so it offers to read and write its files and to
/// run commands for the agent (`fs/*` and `terminal/*`).
pub fn initialize_params_with(name: &str, version: &str, workspace: bool) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {"fs": {"readTextFile": workspace, "writeTextFile": workspace}, "terminal": workspace},
        "clientInfo": {"name": name, "title": name, "version": version},
    })
}

/// What every agent is told about planning: the list is what the client shows as the task card.
pub const PLAN_RULE: &str = "Plan before you act. For any request that edits files or takes more than a couple of commands, your FIRST tool call of the turn is TodoWrite \
with the whole plan in order (short imperative steps, the first one in_progress, the rest pending), preceded by one short sentence saying what you are about to do. \
Keep exactly one step in_progress; mark each step completed as soon as it is done and start the next one in the same TodoWrite call. \
If the plan changes, send the new whole list. Skip the plan only for a plain question or a single quick action.\n\n\
Format deliverables in Markdown. For images use ![description](/absolute/path.png), one per line in display order. \
Group images in one reply for the gallery. For other files use [filename](/absolute/path). Link only actual files. \
Use fenced code blocks with a language identifier such as rust, python, js, sql or json. Keep file and image links outside code blocks.";

pub fn new_session_params(cwd: &str, mcp_servers: Vec<Value>) -> Value {
    json!({"cwd": cwd, "mcpServers": mcp_servers})
}

pub fn prompt_params(session_id: &str, text: &str) -> Value {
    prompt_params_with(session_id, text, &[])
}

/// An image attached to a prompt: base64 data and its MIME type (ACP `image` content block).
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub mime_type: String,
    pub data: String,
}

/// A prompt of text followed by images. The text block is left out when there is only images.
pub fn prompt_params_with(session_id: &str, text: &str, images: &[Image]) -> Value {
    let mut blocks = Vec::new();
    if !text.is_empty() || images.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for i in images {
        blocks.push(json!({"type": "image", "mimeType": i.mime_type, "data": i.data}));
    }
    json!({"sessionId": session_id, "prompt": blocks})
}

/// Display metadata only. Never persist the entire tool input or its command arguments.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolContext {
    pub purpose: Option<String>,
    pub target: Option<String>,
}

fn command_target(command: &str) -> Option<&str> {
    let action = command_action(command)?;
    let mut words = command.split([';', '|', '&', '\n']).find(|part| command_action(part) == Some(action))?.split_whitespace();
    let target = match action {
        "Run tests" | "Check code" | "Build project" => {
            if words.next()? != "cargo" { return None; }
            words.find(|word| matches!(*word, "-p" | "--package"))?;
            words.next()?
        }
        "Read files" | "Review changes" | "Search code" => {
            let last = words.last()?.trim_matches(['\'', '"']).rsplit('/').next()?;
            if !last.contains('.') || last.starts_with('.') { return None; }
            last
        }
        _ => return None,
    };
    (!target.is_empty() && target.len() <= 80 && !target.starts_with('-')
        && target.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))).then_some(target)
}

fn tool_context(u: &Value) -> ToolContext {
    let raw = &u["rawInput"];
    let args = raw.get("arguments").filter(|v| v.is_object()).unwrap_or(raw);
    let purpose = [&args["purpose"], &raw["purpose"], &args["description"], &args["justification"]]
        .into_iter().filter_map(Value::as_str).map(str::trim).find(|s| !s.is_empty())
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect());
    let target = [&args["path"], &args["file_path"], &u["locations"][0]["path"]]
        .into_iter().filter_map(Value::as_str).filter_map(|s| s.rsplit(['/', '\\']).next())
        .find(|s| !s.is_empty() && s.len() <= 100 && !s.contains(['?', '#']) && !s.chars().any(char::is_control))
        .or_else(|| {
            let command = &args["command"];
            command.as_str().or_else(|| command.as_array()?.last()?.as_str()).or_else(|| u["title"].as_str()).and_then(command_target)
        }).map(str::to_owned);
    ToolContext { purpose, target }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolCall {
    pub context: ToolContext,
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
    ToolCallUpdate { context: ToolContext, id: String, title: Option<String>, status: Option<String>, text: Option<String> },
    Plan(Vec<PlanEntry>),
    Commands(Vec<(String, String)>),
    /// The agent switched mode by itself (or confirmed a switch).
    CurrentMode(String),
    /// The full set of session options, after any of them changed.
    ConfigOptions(Choices),
    /// How much of the context window the session uses (`usage_update`).
    Usage { used: u64, size: u64, limits: Vec<Limit> },
    Other(String),
}

/// One account quota window the agent reported (Claude Code: `_meta["_claude/rateLimit"]`).
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Limit {
    /// "five_hour", "seven_day", ...
    pub window: String,
    /// 0.0..=1.0 of the window's quota used.
    pub used: f64,
    /// When the window resets, unix seconds.
    pub resets_at: u64,
}

fn parse_limits(meta: &Value) -> Vec<Limit> {
    let Some(rl) = meta.get("_claude/rateLimit") else { return Vec::new() };
    let mut out: Vec<Limit> = rl["unifiedWindows"]
        .as_object()
        .map(|m| m.iter().filter_map(|(k, w)| Some(Limit { window: k.clone(), used: w["utilization"].as_f64()?, resets_at: w["resetsAt"].as_u64().unwrap_or(0) })).collect())
        .unwrap_or_default();
    if out.is_empty() {
        if let (Some(window), Some(used)) = (rl["rateLimitType"].as_str(), rl["utilization"].as_f64()) {
            out.push(Limit { window: window.into(), used, resets_at: rl["resetsAt"].as_u64().unwrap_or(0) });
        }
    }
    out.sort_by_key(|a| a.resets_at);
    out
}

/// Summarize common shell operations without storing arguments from rawInput.
pub fn command_action(command: &str) -> Option<&'static str> {
    for segment in command.split([';', '&', '|', '\n']) {
        let segment = segment.trim();
        let segment = ["Run ", "Ran ", "Bash: ", "run_command: ", "bash -lc ", "sh -c ", "zsh -lc "]
            .iter().find_map(|prefix| segment.strip_prefix(prefix)).unwrap_or(segment);
        let mut words = segment.split_whitespace();
        let Some(first) = words.next() else { continue };
        let exe = first.rsplit('/').next()?.trim_matches(['\'','"', '`']);
        let arg = words.next().unwrap_or_default();
        let action = match (exe, arg) {
            ("cd" | "export" | "env", _) => continue,
            ("git", "grep") | ("rg" | "grep" | "ag", _) => "Search code",
            ("git", "diff" | "status" | "show") => "Review changes",
            ("git", "log" | "blame") => "Check commit history",
            ("git", _) => "Run Git",
            ("ls" | "find" | "tree" | "pwd" | "fd", _) => "Inspect project files",
            ("cat" | "head" | "tail" | "less" | "awk", _) => "Read files",
            ("sed", a) if a.starts_with("-i") => "Edit files",
            ("sed", _) => "Read files",
            ("cargo" | "go" | "npm" | "pnpm" | "yarn", "test") | ("pytest" | "jest" | "vitest", _) => "Run tests",
            ("cargo", "check" | "clippy") | ("tsc" | "eslint", _) => "Check code",
            ("cargo" | "go" | "yarn" | "pnpm", "build") | ("make" | "cmake", _) => "Build project",
            ("npm" | "pnpm" | "yarn", "run") => match words.next()? {
                "build" => "Build project", "test" => "Run tests", "lint" => "Check code", _ => "Run project script",
            },
            ("python" | "python3", _) => "Run Python script",
            ("node", _) => "Run JavaScript",
            ("curl" | "wget", _) => "Request web content",
            _ => continue,
        };
        return Some(action);
    }
    None
}

fn tool_title(u: &Value) -> String {
    let title = str_field(u, "title");
    if matches!(title.rsplit("__").next(), Some("run_command" | "Bash" | "Shell" | "Terminal" | "")) {
        let raw = &u["rawInput"];
        let command = raw.get("arguments").filter(|v| v.is_object()).unwrap_or(raw).get("command").unwrap_or(&Value::Null);
        if let Some(action) = command.as_str().or_else(|| command.as_array()?.last()?.as_str()).and_then(command_action) {
            return action.into();
        }
    }
    title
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
            context: tool_context(u),
            id: str_field(u, "toolCallId"),
            title: tool_title(u),
            kind: str_field(u, "kind"),
            status: str_field(u, "status"),
            text: text(u),
        }),
        "tool_call_update" => Update::ToolCallUpdate {
            context: tool_context(u),
            id: str_field(u, "toolCallId"),
            title: opt_str(u, "title"),
            status: opt_str(u, "status"),
            text: u.get("content").map(content_text).filter(|t| !t.is_empty()),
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
        "usage_update" => Update::Usage { used: u.get("used").and_then(Value::as_u64).unwrap_or(0), size: u.get("size").and_then(Value::as_u64).unwrap_or(0), limits: parse_limits(&u["_meta"]) },
        "current_mode_update" => Update::CurrentMode(str_field(u, "currentModeId")),
        "config_option_update" => Update::ConfigOptions(parse_choices(&serde_json::json!({"configOptions": u.get("configOptions").cloned().unwrap_or(Value::Null)}))),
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
            context: tool_context(tool),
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
    fn reads_the_quota_windows_claude_code_reports() {
        let u = json!({"sessionId":"s","update":{"sessionUpdate":"usage_update","used":1,"size":2,"_meta":{"_claude/rateLimit":{"unifiedWindows":{
            "seven_day":{"utilization":0.43,"resetsAt":1797912000,"status":"allowed"},"five_hour":{"utilization":0.36,"resetsAt":1797573600}}}}}});
        let Some((_, Update::Usage { limits, .. })) = parse_update(&u) else { panic!() };
        assert_eq!(limits.iter().map(|l| (l.window.as_str(), l.resets_at)).collect::<Vec<_>>(), vec![("five_hour", 1797573600), ("seven_day", 1797912000)]);
        assert!((limits[0].used - 0.36).abs() < 1e-9);
    }

    #[test]
    fn reads_context_usage() {
        let u = json!({"sessionId":"s","update":{"sessionUpdate":"usage_update","used":53000,"size":200000}});
        assert!(matches!(parse_update(&u), Some((_, Update::Usage { used: 53000, size: 200000, .. }))));
    }

    #[test]
    fn reads_the_plugins_a_proxy_attached() {
        let r = json!({"sessionId":"s","_meta":{"v9":{"plugins":[{"name":"a","description":"d"},{"name":"b"}]}}});
        assert_eq!(parse_plugins(&r), vec![("a".to_string(), "d".to_string()), ("b".to_string(), String::new())]);
        assert!(parse_plugins(&json!({})).is_empty());
    }

    #[test]
    fn prompt_with_images_adds_image_blocks() {
        let img = Image { mime_type: "image/png".into(), data: "AAAA".into() };
        let v = prompt_params_with("s", "look", std::slice::from_ref(&img));
        assert_eq!(v["prompt"][0], json!({"type": "text", "text": "look"}));
        assert_eq!(v["prompt"][1], json!({"type": "image", "mimeType": "image/png", "data": "AAAA"}));
        // images alone: no empty text block
        let v = prompt_params_with("s", "", &[img]);
        assert_eq!(v["prompt"].as_array().unwrap().len(), 1);
        assert_eq!(v["prompt"][0]["type"], "image");
    }

    #[test]
    fn shell_actions_use_only_the_operation_from_raw_input() {
        assert_eq!(command_target("cd src; cargo test -p v9-client --offline"), Some("v9-client"));
        assert_eq!(command_target("sed -n '5,10p' src/ui.rs"), Some("ui.rs"));
        assert_eq!(command_target("curl https://example.com/?token=secret"), None);
        assert_eq!(command_action("cd src; git grep name | head"), Some("Search code"));
        assert_eq!(command_action("Run cargo test --offline"), Some("Run tests"));
        assert_eq!(command_action("sed -n '1,5p' ui.rs"), Some("Read files"));
        assert_eq!(command_action("sed -i 's/a/b/' ui.rs"), Some("Edit files"));
        assert_eq!(tool_title(&json!({"title":"run_command","rawInput":{"command":"cargo check --token secret"}})), "Check code");
        assert_eq!(tool_title(&json!({"title":"Custom action","rawInput":{"command":"cargo test"}})), "Custom action");
    }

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


// ---------------------------------------------------------------- mode and model choices

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceKind {
    Mode,
    Model,
    /// How hard the model thinks (`thought_level`); config options only.
    Effort,
}

/// How a choice is changed: through a session config option, or through the older
/// `session/set_mode` / `session/set_model` methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    Config(String),
    Method,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceOption {
    /// The agent marked this option (`_meta.requiresUsageCredits`) as drawing on paid usage credits.
    pub credits: bool,
    pub value: String,
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub via: Via,
    pub current: String,
    pub options: Vec<ChoiceOption>,
}

impl Choice {
    pub fn current_name(&self) -> &str {
        self.options.iter().find(|o| o.value == self.current).map(|o| o.name.as_str()).unwrap_or(&self.current)
    }
}

/// What the agent lets the user pick for a session: a permission mode and a model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    pub mode: Option<Choice>,
    pub model: Option<Choice>,
    pub effort: Option<Choice>,
}

impl Choices {
    pub fn get(&self, kind: ChoiceKind) -> Option<&Choice> {
        match kind {
            ChoiceKind::Mode => self.mode.as_ref(),
            ChoiceKind::Model => self.model.as_ref(),
            ChoiceKind::Effort => self.effort.as_ref(),
        }
    }

    pub fn set_current(&mut self, kind: ChoiceKind, value: &str) {
        let slot = match kind {
            ChoiceKind::Mode => &mut self.mode,
            ChoiceKind::Model => &mut self.model,
            ChoiceKind::Effort => &mut self.effort,
        };
        if let Some(c) = slot {
            c.current = value.to_string();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.mode.is_none() && self.model.is_none() && self.effort.is_none()
    }
}

/// Reads the mode and model an agent offers from a `session/new`, `session/load` or
/// `session/resume` result (or a `{"configOptions": [...]}` wrapper). Session config options
/// win; the older `modes` / `models` fields fill what they leave out.
/// What the proxy attached to a session (`result._meta.v9.plugins`): name and description of each.
pub fn parse_plugins(result: &Value) -> Vec<(String, String)> {
    result["_meta"]["v9"]["plugins"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| Some((p["name"].as_str()?.to_string(), p["description"].as_str().unwrap_or("").to_string()))).collect())
        .unwrap_or_default()
}

pub fn parse_choices(result: &Value) -> Choices {
    let mut out = Choices::default();
    for opt in result.get("configOptions").and_then(Value::as_array).into_iter().flatten() {
        let id = str_field(opt, "id");
        let category = str_field(opt, "category");
        let kind = match (category.as_str(), id.as_str()) {
            ("mode", _) | (_, "mode") => ChoiceKind::Mode,
            ("model", _) | (_, "model") => ChoiceKind::Model,
            ("thought_level", _) | (_, "effort") => ChoiceKind::Effort,
            _ => continue,
        };
        let mut options = Vec::new();
        for o in opt.get("options").and_then(Value::as_array).into_iter().flatten() {
            // an option is {value, name}; a group is {group, name, options: [..]}
            let items: Vec<&Value> = match o.get("options").and_then(Value::as_array) {
                Some(group) => group.iter().collect(),
                None => vec![o],
            };
            for i in items {
                let value = str_field(i, "value");
                if !value.is_empty() {
                    options.push(ChoiceOption { credits: i["_meta"]["requiresUsageCredits"] == true, name: opt_str(i, "name").unwrap_or_else(|| value.clone()), description: str_field(i, "description"), value });
                }
            }
        }
        if options.is_empty() {
            continue;
        }
        let choice = Choice { via: Via::Config(id), current: str_field(opt, "currentValue"), options };
        match kind {
            ChoiceKind::Mode => out.mode.get_or_insert(choice),
            ChoiceKind::Model => out.model.get_or_insert(choice),
            ChoiceKind::Effort => out.effort.get_or_insert(choice),
        };
    }
    if out.mode.is_none() {
        out.mode = legacy(result.get("modes"), "currentModeId", "availableModes", "id");
    }
    if out.model.is_none() {
        out.model = legacy(result.get("models"), "currentModelId", "availableModels", "modelId");
    }
    out
}

fn legacy(v: Option<&Value>, current: &str, list: &str, id_key: &str) -> Option<Choice> {
    let v = v?;
    let options: Vec<ChoiceOption> = v
        .get(list)?
        .as_array()?
        .iter()
        .map(|o| ChoiceOption { credits: o["_meta"]["requiresUsageCredits"] == true, value: str_field(o, id_key), name: opt_str(o, "name").unwrap_or_else(|| str_field(o, id_key)), description: str_field(o, "description") })
        .filter(|o| !o.value.is_empty())
        .collect();
    (!options.is_empty()).then(|| Choice { via: Via::Method, current: str_field(v, current), options })
}

/// The request that changes `choice` to `value`.
pub fn set_choice_request(session: &str, kind: ChoiceKind, via: &Via, value: &str) -> (&'static str, Value) {
    match (via, kind) {
        (Via::Config(id), _) => ("session/set_config_option", serde_json::json!({"sessionId": session, "configId": id, "value": value})),
        (Via::Method, ChoiceKind::Mode) => ("session/set_mode", serde_json::json!({"sessionId": session, "modeId": value})),
        (Via::Method, ChoiceKind::Effort) => ("session/set_config_option", serde_json::json!({"sessionId": session, "configId": "effort", "value": value})),
        (Via::Method, ChoiceKind::Model) => ("session/set_model", serde_json::json!({"sessionId": session, "modelId": value})),
    }
}

#[cfg(test)]
mod choice_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_options_win_and_groups_flatten() {
        let c = parse_choices(&json!({
            "configOptions": [
                {"id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "ask",
                 "options": [{"value": "ask", "name": "Ask"}, {"value": "code", "name": "Code", "description": "edits"}]},
                {"id": "m", "name": "Model", "category": "model", "type": "select", "currentValue": "b",
                 "options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "A", "_meta": {"requiresUsageCredits": true}}, {"value": "b", "name": "B"}]}]},
                {"id": "effort", "category": "thought_level", "currentValue": "x", "options": [{"value": "x", "name": "X"}]}
            ],
            "modes": {"currentModeId": "ignored", "availableModes": [{"id": "ignored", "name": "I"}]}
        }));
        let mode = c.mode.unwrap();
        assert_eq!((mode.via.clone(), mode.current.as_str(), mode.options.len()), (Via::Config("mode".into()), "ask", 2));
        assert_eq!(mode.options[1].description, "edits");
        assert_eq!(c.effort.as_ref().unwrap().via, Via::Config("effort".into()));
        let model = c.model.unwrap();
        assert!(model.options[0].credits && !model.options[1].credits);
        assert_eq!((model.via.clone(), model.current_name().to_string(), model.options.len()), (Via::Config("m".into()), "B".to_string(), 2));
    }

    #[test]
    fn legacy_modes_and_models() {
        let c = parse_choices(&json!({
            "modes": {"currentModeId": "plan", "availableModes": [{"id": "plan", "name": "Plan"}, {"id": "default", "name": "Default"}]},
            "models": {"currentModelId": "s", "availableModels": [{"modelId": "s", "name": "Sonnet"}]}
        }));
        assert_eq!(c.mode.as_ref().unwrap().via, Via::Method);
        assert_eq!(c.mode.as_ref().unwrap().current_name(), "Plan");
        assert_eq!(c.model.as_ref().unwrap().options[0].value, "s");
        assert!(parse_choices(&json!({})).is_empty());
        assert!(parse_choices(&json!(null)).is_empty());
    }

    #[test]
    fn requests() {
        assert_eq!(set_choice_request("s", ChoiceKind::Mode, &Via::Method, "plan"), ("session/set_mode", json!({"sessionId": "s", "modeId": "plan"})));
        assert_eq!(set_choice_request("s", ChoiceKind::Model, &Via::Method, "m"), ("session/set_model", json!({"sessionId": "s", "modelId": "m"})));
        assert_eq!(set_choice_request("s", ChoiceKind::Model, &Via::Config("model".into()), "m"), ("session/set_config_option", json!({"sessionId": "s", "configId": "model", "value": "m"})));
    }

    #[test]
    fn mode_updates_parse() {
        let u = parse_update(&json!({"sessionId": "s", "update": {"sessionUpdate": "current_mode_update", "currentModeId": "code"}})).unwrap();
        assert_eq!(u.1, Update::CurrentMode("code".into()));
    }
}

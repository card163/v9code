//! A scripted ACP agent for tests and demos. Prompts drive what it does:
//!   `echo:<text>`      streams <text> back in two chunks
//!   `mcp?`             replies with the MCP servers it was given at session/new
//!   `tool`             reports a tool call that completes
//!   `permission`       asks permission and says what the client answered
//!   `state?`           replies with the current mode and model
//!   anything else      "mock: <prompt>"
//!
//! It offers a permission mode and a model; `--config-options` offers them as session config
//! options instead of the older `modes` / `models` fields, `--no-choices` offers neither.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn send(v: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}").unwrap();
    out.flush().unwrap();
}

fn update(session: &str, u: Value) {
    send(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":u}}));
}

/// The mode and model the mock offers, in whichever shape it was started with.
fn choices(config_options: bool, mode: &str, model: &str, effort: &str) -> Value {
    let modes = [("ask", "Ask before edits"), ("code", "Edit automatically"), ("plan", "Plan only")];
    let models = [("mock-small", "Mock Small"), ("mock-large", "Mock Large")];
    // the larger model is marked as drawing on paid usage credits
    let model_json = |(v, n): &(&str, &str)| json!({"value": v, "name": n, "_meta": {"requiresUsageCredits": *v == "mock-large"}});
    if config_options {
        json!({"configOptions": [
            {"id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": mode,
             "options": modes.iter().map(|(v, n)| json!({"value": v, "name": n})).collect::<Vec<_>>()},
            {"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
             "options": [{"group": "mock", "name": "Mock", "options": models.iter().map(model_json).collect::<Vec<_>>()}]},
            {"id": "effort", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": effort,
             "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]}
        ]})
    } else {
        json!({
            "modes": {"currentModeId": mode, "availableModes": modes.iter().map(|(v, n)| json!({"id": v, "name": n})).collect::<Vec<_>>()},
            "models": {"currentModelId": model, "availableModels": models.iter().map(|(v, n)| json!({"modelId": v, "name": n})).collect::<Vec<_>>()}
        })
    }
}

fn chunk(session: &str, text: &str) {
    update(session, json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}));
}

fn main() {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut servers = Value::Null;
    // `--load-only`: advertise session/load but not session/resume
    let load_only = std::env::args().any(|a| a == "--load-only");
    let mut next_perm = 1000;
    let config_options = std::env::args().any(|a| a == "--config-options");
    let no_choices = std::env::args().any(|a| a == "--no-choices");
    let mut mode = "ask".to_string();
    let mut model = "mock-small".to_string();
    let mut effort = "medium".to_string();
    while let Some(Ok(line)) = lines.next() {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let (Some(id), Some(method)) = (msg.get("id").cloned(), msg["method"].as_str()) else { continue };
        let params = &msg["params"];
        match method {
            "initialize" => send(json!({"jsonrpc":"2.0","id":id,"result":{
                "protocolVersion":1,
                "agentCapabilities":{"loadSession":true,"sessionCapabilities":if load_only { json!({}) } else { json!({"resume":{}}) },
                    "mcpCapabilities":{"http":true,"sse":false},"promptCapabilities":{}},
                "agentInfo":{"name":"v9-mock-agent","version":"0.1.0"},"authMethods":[]}})),
            "session/new" => {
                servers = params["mcpServers"].clone();
                let cwd = params["cwd"].as_str().unwrap_or("");
                let mut result = if no_choices { json!({}) } else { choices(config_options, &mode, &model, &effort) };
                result["sessionId"] = json!(format!("mock:{cwd}"));
                send(json!({"jsonrpc":"2.0","id":id,"result":result}));
            }
            "session/load" | "session/resume" => {
                let session = params["sessionId"].as_str().unwrap_or("").to_string();
                if !session.starts_with("mock:") || (load_only && method == "session/resume") {
                    send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unknown session"}}));
                    continue;
                }
                servers = params["mcpServers"].clone();
                if method == "session/load" {
                    // loading replays the conversation as updates before answering
                    update(&session, json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"old question"}}));
                    chunk(&session, "old answer");
                }
                let result = if no_choices { json!({}) } else { choices(config_options, &mode, &model, &effort) };
                send(json!({"jsonrpc":"2.0","id":id,"result":if method == "session/load" { Value::Null } else { result }}));
            }
            "session/set_mode" if !no_choices => {
                mode = params["modeId"].as_str().unwrap_or("").to_string();
                send(json!({"jsonrpc":"2.0","id":id,"result":{}}));
            }
            "session/set_model" if !no_choices => {
                model = params["modelId"].as_str().unwrap_or("").to_string();
                send(json!({"jsonrpc":"2.0","id":id,"result":{}}));
            }
            "session/set_config_option" if !no_choices => {
                let value = params["value"].as_str().unwrap_or("").to_string();
                match params["configId"].as_str() {
                    Some("mode") => mode = value,
                    Some("model") => model = value,
                    Some("effort") => effort = value,
                    _ => {}
                }
                send(json!({"jsonrpc":"2.0","id":id,"result":choices(true, &mode, &model, &effort)}));
            }
            "session/prompt" => {
                let session = params["sessionId"].as_str().unwrap_or("").to_string();
                let text = params["prompt"][0]["text"].as_str().unwrap_or("").to_string();
                if let Some(rest) = text.strip_prefix("echo:") {
                    let mid = rest.len() / 2;
                    let mid = (0..=mid).rev().find(|i| rest.is_char_boundary(*i)).unwrap_or(0);
                    chunk(&session, &rest[..mid]);
                    chunk(&session, &rest[mid..]);
                } else if text == "state?" {
                    chunk(&session, &format!("mode={mode} model={model} effort={effort}"));
                } else if text == "mcp?" {
                    chunk(&session, &servers.to_string());
                } else if text == "tools" {
                    for (n, title) in ["Read Cargo.toml", "Run cargo test", "Edit src/main.rs"].iter().enumerate() {
                        let tid = format!("g{n}");
                        update(&session, json!({"sessionUpdate":"tool_call","toolCallId":tid,"title":title,"kind":"execute","status":"in_progress"}));
                        update(&session, json!({"sessionUpdate":"tool_call_update","toolCallId":tid,"status":"completed"}));
                    }
                    chunk(&session, "All three finished.");
                } else if text == "tool" {
                    update(&session, json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read Cargo.toml","kind":"read","status":"in_progress"}));
                    update(&session, json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"[workspace]"}}]}));
                    chunk(&session, "done");
                } else if text == "permission" {
                    next_perm += 1;
                    send(json!({"jsonrpc":"2.0","id":next_perm,"method":"session/request_permission","params":{
                        "sessionId":session,"toolCall":{"toolCallId":"t2","title":"Run rm -rf build","kind":"execute"},
                        "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Reject","kind":"reject_once"}]}}));
                    let answer = loop {
                        let Some(Ok(l)) = lines.next() else { return };
                        let Ok(r) = serde_json::from_str::<Value>(&l) else { continue };
                        if r["id"] == json!(next_perm) {
                            break r["result"]["outcome"].clone();
                        }
                    };
                    let said = match answer["outcome"].as_str() {
                        Some("selected") => format!("selected {}", answer["optionId"].as_str().unwrap_or("")),
                        _ => "cancelled".into(),
                    };
                    chunk(&session, &said);
                } else {
                    chunk(&session, &format!("mock: {text}"));
                }
                send(json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}));
            }
            _ => send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("method not found: {method}")}})),
        }
    }
}

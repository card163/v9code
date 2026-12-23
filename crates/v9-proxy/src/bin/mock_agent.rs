//! A scripted ACP agent for tests and demos. Prompts drive what it does:
//!   `echo:<text>`      streams <text> back in two chunks
//!   `meta?`            replies with the `_meta` it was given at session/new
//!   `mcpcall:<tool>:<json>` calls a tool of the v9-workspace MCP server it was given
//!   `mcp?`             replies with the MCP servers it was given at session/new
//!   `stream:<n>:<ms>`  streams n one-word chunks, <ms> apart
//!   `tool`             reports a tool call that completes
//!   `permission`       asks permission and says what the client answered
//!   `state?`           replies with the current mode and model
//!   `fs:read:<path>`   reads the file through the client (`fs/read_text_file`)
//!   `fs:write:<path>:<text>` writes it through the client (`fs/write_text_file`)
//!   `term:<command>`   runs `sh -c <command>` through the client (`terminal/*`)
//!   anything else      "mock: <prompt>"
//!
//! It offers a permission mode and a model; `--config-options` offers them as session config
//! options instead of the older `modes` / `models` fields, `--no-choices` offers neither.
//! `--no-images` does not advertise `promptCapabilities.image`.
//! `--helper` starts a long `sleep 31337` in its process group, as a real agent starts helpers and commands.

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

/// Sends a request to the client and waits for its answer (other lines are skipped).
fn ask_client(lines: &mut impl Iterator<Item = std::io::Result<String>>, next_id: &mut u64, method: &str, params: Value) -> Result<Value, String> {
    *next_id += 1;
    let id = *next_id;
    send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    loop {
        let Some(Ok(l)) = lines.next() else { return Err("the client went away".into()) };
        let Ok(r) = serde_json::from_str::<Value>(&l) else { continue };
        if r["id"] == json!(id) && r.get("method").is_none() {
            return match r.get("error") {
                Some(e) => Err(e["message"].as_str().unwrap_or("error").to_string()),
                None => Ok(r["result"].clone()),
            };
        }
    }
}

/// Calls a tool of the `v9-workspace` MCP server (HTTP, blocking) and returns its text.
fn call_workspace(servers: &Value, tool: &str, args: Value) -> String {
    use std::io::{Read, Write};
    let Some(entry) = servers.as_array().and_then(|l| l.iter().find(|s| s["name"] == "v9-workspace")) else { return "error: no v9-workspace server".into() };
    let url = entry["url"].as_str().unwrap_or("");
    let addr = url.trim_start_matches("http://").split('/').next().unwrap_or("");
    let auth = entry["headers"][0]["value"].as_str().unwrap_or("");
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let Ok(mut stream) = std::net::TcpStream::connect(addr) else { return "error: cannot connect".into() };
    let req = format!("POST /mcp HTTP/1.1\r\nhost: {addr}\r\nauthorization: {auth}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
    if stream.write_all(req.as_bytes()).is_err() {
        return "error: cannot send".into();
    }
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let json_body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    let v: Value = serde_json::from_str(json_body).unwrap_or(Value::Null);
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or("?").to_string();
    if v["result"]["isError"] == json!(true) { format!("error: {text}") } else { text }
}

fn chunk(session: &str, text: &str) {
    update(session, json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}));
}

fn main() {
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut servers = Value::Null;
    // `--load-only`: advertise session/load but not session/resume
    if std::env::args().any(|a| a == "--helper") {
        let _ = std::process::Command::new("sleep").arg("31337").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    }
    let load_only = std::env::args().any(|a| a == "--load-only");
    let reject_restore = std::env::args().any(|a| a == "--reject-restore");
    let no_restore = std::env::args().any(|a| a == "--no-restore");
    let mut restored = false;
    let mut next_perm = 1000;
    let mut next_client = 5000u64;
    let mut meta = Value::Null;
    let config_options = std::env::args().any(|a| a == "--config-options");
    let no_choices = std::env::args().any(|a| a == "--no-choices");
    let no_images = std::env::args().any(|a| a == "--no-images");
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
                "agentCapabilities":{"loadSession":!no_restore,"sessionCapabilities":if load_only || no_restore { json!({}) } else { json!({"resume":{}}) },
                    "mcpCapabilities":{"http":true,"sse":false},"promptCapabilities":{"image":!no_images}},
                "agentInfo":{"name":"v9-mock-agent","version":"0.1.0"},"authMethods":[]}})),
            "session/new" => {
                servers = params["mcpServers"].clone();
                meta = params["_meta"].clone();
                let cwd = params["cwd"].as_str().unwrap_or("");
                let mut result = if no_choices { json!({}) } else { choices(config_options, &mode, &model, &effort) };
                result["sessionId"] = json!(format!("mock:{cwd}"));
                send(json!({"jsonrpc":"2.0","id":id,"result":result}));
            }
            "session/load" | "session/resume" => {
                let session = params["sessionId"].as_str().unwrap_or("").to_string();
                if reject_restore || no_restore || !session.starts_with("mock:") || (load_only && method == "session/resume") {
                    send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unknown session"}}));
                    continue;
                }
                servers = params["mcpServers"].clone();
                restored = true;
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
                if text == "process?" {
                    chunk(&session, &format!("{}:{restored}:{model}:{session}", std::process::id()));
                } else if let Some(rest) = text.strip_prefix("echo:") {
                    let mid = rest.len() / 2;
                    let mid = (0..=mid).rev().find(|i| rest.is_char_boundary(*i)).unwrap_or(0);
                    chunk(&session, &rest[..mid]);
                    chunk(&session, &rest[mid..]);
                    update(&session, json!({"sessionUpdate":"usage_update","used":53000,"size":200000}));
                } else if let Some(rest) = text.strip_prefix("stream:") {
                    // `stream:<chunks>:<ms between them>`: a long reply arriving word by word
                    let (n, ms) = rest.split_once(':').unwrap_or((rest, "0"));
                    let (n, ms): (usize, u64) = (n.parse().unwrap_or(0), ms.parse().unwrap_or(0));
                    for i in 0..n {
                        chunk(&session, &format!("word{i} "));
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                    }
                } else if let Some(path) = text.strip_prefix("fs:read:") {
                    let said = match ask_client(&mut lines, &mut next_client, "fs/read_text_file", json!({"sessionId": session, "path": path})) {
                        Ok(r) => format!("read: {}", r["content"].as_str().unwrap_or("")),
                        Err(e) => format!("error: {e}"),
                    };
                    chunk(&session, &said);
                } else if let Some(rest) = text.strip_prefix("fs:write:") {
                    let (path, content) = rest.split_once(':').unwrap_or((rest, ""));
                    let said = match ask_client(&mut lines, &mut next_client, "fs/write_text_file", json!({"sessionId": session, "path": path, "content": content})) {
                        Ok(_) => "written".to_string(),
                        Err(e) => format!("error: {e}"),
                    };
                    chunk(&session, &said);
                } else if let Some(cmd) = text.strip_prefix("term:") {
                    let said = (|| -> Result<String, String> {
                        let t = ask_client(&mut lines, &mut next_client, "terminal/create", json!({"sessionId": session, "command": "sh", "args": ["-c", cmd]}))?;
                        let tid = t["terminalId"].as_str().unwrap_or("").to_string();
                        let exit = ask_client(&mut lines, &mut next_client, "terminal/wait_for_exit", json!({"sessionId": session, "terminalId": tid}))?;
                        let out = ask_client(&mut lines, &mut next_client, "terminal/output", json!({"sessionId": session, "terminalId": tid}))?;
                        let _ = ask_client(&mut lines, &mut next_client, "terminal/release", json!({"sessionId": session, "terminalId": tid}));
                        Ok(format!("exit={} out={}", exit["exitCode"], out["output"].as_str().unwrap_or("").trim()))
                    })()
                    .unwrap_or_else(|e| format!("error: {e}"));
                    chunk(&session, &said);
                } else if text == "state?" {
                    chunk(&session, &format!("mode={mode} model={model} effort={effort}"));
                } else if text == "meta?" {
                    chunk(&session, &meta.to_string());
                } else if let Some(rest) = text.strip_prefix("mcpcall:") {
                    let (tool, args) = rest.split_once(':').unwrap_or((rest, "{}"));
                    let said = call_workspace(&servers, tool, serde_json::from_str(args).unwrap_or(json!({})));
                    chunk(&session, &said);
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

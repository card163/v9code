//! A scripted ACP agent for tests and demos. Prompts drive what it does:
//!   `echo:<text>`      streams <text> back in two chunks
//!   `mcp?`             replies with the MCP servers it was given at session/new
//!   `tool`             reports a tool call that completes
//!   `permission`       asks permission and says what the client answered
//!   anything else      "mock: <prompt>"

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
                send(json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":format!("mock:{cwd}")}}));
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
                send(json!({"jsonrpc":"2.0","id":id,"result":if method == "session/load" { Value::Null } else { json!({}) }}));
            }
            "session/prompt" => {
                let session = params["sessionId"].as_str().unwrap_or("").to_string();
                let text = params["prompt"][0]["text"].as_str().unwrap_or("").to_string();
                if let Some(rest) = text.strip_prefix("echo:") {
                    let mid = rest.len() / 2;
                    let mid = (0..=mid).rev().find(|i| rest.is_char_boundary(*i)).unwrap_or(0);
                    chunk(&session, &rest[..mid]);
                    chunk(&session, &rest[mid..]);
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

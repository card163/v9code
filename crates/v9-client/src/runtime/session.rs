//! Connecting to a proxy: probing it, listing its agents, and opening (or taking up again) an agent session.

use super::*;

pub(super) async fn probe(link: &ProxyLink) -> Result<String, String> {
    let (client, _incoming) = AcpClient::new(connect_ws(link).await?);
    let init = client.request("initialize", acp::initialize_params("v9-client", env!("CARGO_PKG_VERSION"))).await.map_err(|e| e.to_string())?;
    let info = &init["agentInfo"];
    let name = info["title"].as_str().or(info["name"].as_str()).unwrap_or("agent");
    Ok(match info["version"].as_str() {
        Some(v) => format!("{name} {v}"),
        None => name.to_string(),
    })
}

/// The agent names a proxy advertises in its `initialize` answer (`_meta.v9.agents`); an older proxy says none.
pub(super) async fn list_agents(link: &ProxyLink) -> Result<(Vec<String>, Option<String>), String> {
    let (client, _incoming) = AcpClient::new(connect_ws(link).await?);
    let init = client.request("initialize", acp::initialize_params("v9-client", env!("CARGO_PKG_VERSION"))).await.map_err(|e| e.to_string())?;
    let meta = &init["_meta"]["v9"];
    let names = meta["agents"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok((names, meta["defaultAgent"].as_str().map(String::from)))
}

/// How an earlier session can be taken up again, given what the agent advertised.
#[derive(Debug, PartialEq)]
pub(super) enum Restore {
    /// `session/resume`: continues without replaying the history.
    Resume,
    /// `session/load`: replays the whole history as updates, which we already have.
    Load,
}

pub(super) fn restore_method(init: &Value) -> Option<Restore> {
    let caps = &init["agentCapabilities"];
    if !caps["sessionCapabilities"]["resume"].is_null() {
        Some(Restore::Resume)
    } else if caps["loadSession"] == json!(true) {
        Some(Restore::Load)
    } else {
        None
    }
}

/// Returns the session id and whether an earlier session came back (`None`: none was tried).
/// Client, incoming messages, session id, whether a restore was tried (and worked), choices, and whether the agent takes images.
pub(super) type Opened = (AcpClient, tmpsc::UnboundedReceiver<Incoming>, String, Option<bool>, acp::Choices, bool, Vec<(String, String)>, usage::Capabilities);

/// How long an earlier session may take to come back. An agent that never answers `session/resume`
/// (still busy with the old connection, say) must not keep the thread disconnected for good.
const RESTORE_WAIT: Duration = Duration::from_secs(15);

/// A connection to the proxy with the agent initialized on it.
async fn connect_init(link: &ProxyLink, cwd: &str, workspace: bool, status: &tmpsc::UnboundedSender<bool>) -> Result<(AcpClient, tmpsc::UnboundedReceiver<Incoming>, Value), String> {
    let status = status.clone();
    let (client, incoming) = AcpClient::new(v9_core::recovery::connect_with_status(link, move |active| { let _ = status.send(active); }).await?);
    let mut init_params = acp::initialize_params_with("v9-client", env!("CARGO_PKG_VERSION"), workspace);
    if workspace {
        init_params["_meta"] = json!({"v9": {"computer": local::computer_info(cwd, link.agent.as_deref())}});
    }
    let init = client.request("initialize", init_params).await.map_err(|e| e.to_string())?;
    Ok((client, incoming, init))
}

pub(super) async fn open_session(link: &ProxyLink, cwd: &str, resume: Option<&str>, workspace: bool, status: tmpsc::UnboundedSender<bool>) -> Result<Opened, String> {
    let rpc = |e: RpcError| e.to_string();
    let (mut client, mut incoming, mut init) = connect_init(link, cwd, workspace, &status).await?;
    let mut tried = None;
    if let (Some(old), Some(how)) = (resume, restore_method(&init)) {
        let method = if how == Restore::Resume { "session/resume" } else { "session/load" };
        let params = acp::new_session_params(cwd, vec![]);
        let params = json!({"sessionId": old, "cwd": params["cwd"], "mcpServers": params["mcpServers"]});
        match tokio::time::timeout(RESTORE_WAIT, client.request(method, params)).await {
            Ok(Ok(result)) => {
                // a load streams the old conversation before it answers; this thread already shows it
                while let Ok(Incoming::Notification { .. }) = incoming.try_recv() {}
                let images = init["agentCapabilities"]["promptCapabilities"]["image"] == json!(true);
                return Ok((client, incoming, old.to_string(), Some(true), acp::parse_choices(&result), images, acp::parse_plugins(&result), usage::Capabilities::from_init(&init)));
            }
            Ok(Err(_)) => tried = Some(false),
            Err(_) => {
                // no answer: the connection may be stuck behind it, so the new session gets a fresh one
                tried = Some(false);
                (client, incoming, init) = connect_init(link, cwd, workspace, &status).await?;
            }
        }
    } else if resume.is_some() {
        tried = Some(false);
    }
    // ACP: an agent takes images only when it says so
    let images = init["agentCapabilities"]["promptCapabilities"]["image"] == json!(true);
    let usage = usage::Capabilities::from_init(&init);
    let mut new = acp::new_session_params(cwd, vec![]);
    new["_meta"] = json!({"systemPrompt": {"append": acp::PLAN_RULE}});
    let s = client.request("session/new", new).await.map_err(rpc)?;
    let id = s["sessionId"].as_str().ok_or("the agent returned no session id")?.to_string();
    Ok((client, incoming, id, tried, acp::parse_choices(&s), images, acp::parse_plugins(&s), usage))
}

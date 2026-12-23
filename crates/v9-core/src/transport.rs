//! A transport is a pair of line channels. Everything above it (the proxy's relay,
//! the ACP client) is written once against that pair, whatever carries the lines.

use std::collections::HashMap;
use std::process::Stdio;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use crate::line_queue::{channel, LineReceiver, LineSender};
use tokio_tungstenite::tungstenite::Message;

use crate::link::ProxyLink;

pub struct Lines {
    pub tx: LineSender,
    pub rx: LineReceiver,
}

/// Connects to a proxy. Fails with the HTTP status when the proxy refuses (401 bad
/// token, 404 unknown agent).
pub async fn connect_ws(link: &ProxyLink) -> Result<Lines, String> {
    let url = link.url()?;
    let (ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.map_err(connect_error)?;
    let (mut sink, mut stream) = ws.split();
    let (out_tx, mut out_rx) = channel();
    let (in_tx, in_rx) = channel();
    tokio::spawn(async move {
        // a ping now and then keeps NATs and proxies from dropping an idle connection, and makes a dead one fail soon
        let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(20));
        keepalive.tick().await;
        loop {
            tokio::select! {
                line = out_rx.recv() => match line {
                    Some(line) => {
                        if sink.send(Message::text(line)).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                _ = keepalive.tick() => {
                    if sink.send(Message::Ping(Default::default())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            match msg {
                Message::Text(t) => {
                    if in_tx.forward(t.to_string()).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });
    Ok(Lines { tx: out_tx, rx: in_rx })
}

/// The memory history a proxy keeps (`?stats=1`): one message, no agent started. An older proxy
/// ignores the parameter and starts its agent, so this gives up on anything but a quick answer.
pub async fn fetch_stats(link: &ProxyLink) -> Result<serde_json::Value, String> {
    let url = format!("{}&stats=1", link.url()?);
    let ask = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.map_err(connect_error)?;
        let reply = loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => break t.to_string(),
                Some(Ok(Message::Close(_))) | None => return Err("the proxy sent no history".to_string()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.to_string()),
            }
        };
        let _ = ws.close(None).await;
        serde_json::from_str::<serde_json::Value>(&reply).map_err(|_| "not a history".to_string())
    };
    let v = tokio::time::timeout(std::time::Duration::from_secs(10), ask).await.map_err(|_| "timed out".to_string())??;
    // an older proxy answers with its own protocol messages instead
    v.get("samples").is_some().then_some(v).ok_or_else(|| "this proxy does not keep a history yet".to_string())
}

pub struct Spawn<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub cwd: Option<&'a str>,
    pub env: &'a HashMap<String, String>,
    /// Variables of this process the child must not inherit (the proxy's own secrets).
    pub env_remove: &'a [&'a str],
}

/// Starts an agent as a child process speaking ACP on stdio. The child is killed when
/// the returned handle is dropped.
pub fn spawn_stdio(spec: Spawn<'_>) -> Result<(Lines, Child), String> {
    let mut cmd = Command::new(spec.program);
    // Keep the adapter and its descendants in a session-specific process group.
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.args(spec.args)
        .envs(spec.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    for name in spec.env_remove {
        cmd.env_remove(name);
    }
    if let Some(dir) = spec.cwd {
        cmd.current_dir(dir);
    }
    // no console window flashing up for a child of a GUI app
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {}: {e}", spec.program))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (out_tx, mut out_rx) = channel();
    let (in_tx, in_rx) = channel();
    tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err()
                || stdin.write_all(b"\n").await.is_err()
                || stdin.flush().await.is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            if in_tx.forward(line).await.is_err() {
                break;
            }
        }
    });
    Ok((Lines { tx: out_tx, rx: in_rx }, child))
}

pub(crate) fn connect_error(e: tokio_tungstenite::tungstenite::Error) -> String {
    match e {
        tokio_tungstenite::tungstenite::Error::Http(r) => match r.status().as_u16() {
            401 => "the proxy rejected the access token (401)".to_string(),
            404 => "the proxy does not know that agent (404)".to_string(),
            503 => "the proxy has no free session slot (503)".to_string(),
            c => format!("the proxy answered HTTP {c}"),
        },
        e => format!("cannot reach the proxy: {e}"),
    }
}

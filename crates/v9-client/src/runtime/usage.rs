//! Polls the quota for the selected thread independently of window frames and prompts.

use super::*;
use v9_core::acp::Limit;
use v9_core::quota::{Claim, ResetResponse, UsageSnapshot, CLAUDE_USAGE, CODEX_USAGE, UNCONFIRMED};

const INTERVAL: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
pub(super) struct Capabilities {
    pub quota: bool,
    /// The usage extension the proxy answers for this agent, which reads the account on the agent host.
    pub method: Option<&'static str>,
}

impl Capabilities {
    /// What the proxy said in its `initialize` answer.
    pub(super) fn from_init(init: &Value) -> Self {
        let meta = &init["_meta"]["v9"];
        let method = if meta["codexUsage"] == json!(true) {
            Some(CODEX_USAGE)
        } else if meta["claudeUsage"] == json!(true) {
            Some(CLAUDE_USAGE)
        } else {
            None
        };
        Self { quota: init["agentCapabilities"]["quota"].is_object(), method }
    }
}

pub(super) async fn poll(
    thread: String,
    link: ProxyLink,
    client: AcpClient,
    emit: Emit,
    caps: Capabilities,
) {
    if !caps.quota && caps.method.is_none() {
        std::future::pending::<()>().await;
    }
    let mut focus = emit.focus.subscribe();
    loop {
        if focus
            .wait_for(|selected| selected.as_deref() == Some(thread.as_str()))
            .await
            .is_err()
        {
            return;
        }
        let started = tokio::time::Instant::now();
        let snapshot = tokio::select! {
            snapshot = read(&client, &caps) => snapshot,
            _ = focus.changed() => continue,
        };
        emit.out(Out::AgentUsage {
            thread: thread.clone(),
            link: link.clone(),
            started: started.into_std(),
            snapshot,
        });
        tokio::select! {
            _ = tokio::time::sleep_until(started + INTERVAL) => {}
            _ = focus.changed() => {}
        }
    }
}

async fn read(client: &AcpClient, caps: &Capabilities) -> UsageSnapshot {
    let standard = async {
        if !caps.quota {
            return None;
        }
        ask(client, "quota/status", json!({})).await.ok()
    };
    let account = async {
        let Some(method) = caps.method else {
            return UsageSnapshot::default();
        };
        ask(client, method, json!({}))
            .await
            .ok()
            .and_then(|v| serde_json::from_value::<ResetResponse>(v).ok())
            .map(|response| response.snapshot)
            .unwrap_or_default()
    };
    let (standard, mut snapshot) = tokio::join!(standard, account);
    if caps.quota {
        let Some(standard) = standard else {
            return UsageSnapshot::default();
        };
        snapshot.windows = windows(&standard);
        let first_party_codex = standard["pools"]
            .as_array()
            .is_some_and(|pools| pools.iter().any(|pool| pool["poolId"] == "codex"));
        if !first_party_codex {
            snapshot.resets = None;
            snapshot.offer = None;
        }
    }
    snapshot
}

pub(super) async fn redeem(client: &AcpClient, method: Option<&'static str>, claim: &Claim) -> Result<ResetResponse, i64> {
    let method = method.ok_or(UNCONFIRMED)?;
    let reply = ask(client, method, json!({"claim": claim})).await?;
    serde_json::from_value(reply).map_err(|_| UNCONFIRMED)
}

async fn ask(client: &AcpClient, method: &str, params: Value) -> Result<Value, i64> {
    tokio::time::timeout(TIMEOUT, client.request(method, params))
        .await
        .map_err(|_| UNCONFIRMED)?
        .map_err(|e| e.code)
}

fn windows(value: &Value) -> Vec<Limit> {
    let Some(pools) = value["pools"].as_array() else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for pool in pools {
        let Some(meters) = pool["meters"].as_array() else {
            continue;
        };
        for meter in meters {
            let Some(used) = meter["usedPercent"].as_f64() else {
                continue;
            };
            let id = meter["meterId"].as_str();
            let label = meter["label"].as_str().or(id).unwrap_or("Usage");
            let window = match (pool["poolId"].as_str(), id, meter["window"].as_str()) {
                (Some("codex"), _, Some("PT5H")) | (_, Some("five_hour"), _) => "five_hour",
                (Some("codex"), _, Some("P7D")) | (_, Some("seven_day"), _) => "seven_day",
                _ => label,
            };
            let resets_at = meter["resetsAt"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .and_then(|at| u64::try_from(at.timestamp()).ok())
                .or_else(|| meter["resetsAt"].as_u64())
                .unwrap_or(0);
            windows.push(Limit {
                window: window.into(),
                used: used / 100.0,
                resets_at,
            });
        }
    }
    windows
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use v9_core::{recovery::pair, rpc::Msg, transport::Lines};

    async fn answer(wire: &mut Lines, method: &str, result: Value) {
        let request = wire.rx.recv().await.unwrap();
        let Msg::Request {
            id,
            method: actual,
            params,
        } = Msg::parse(&request).unwrap()
        else {
            panic!("expected a quota request");
        };
        assert_eq!(actual, method);
        assert!(params.get("claim").is_none());
        wire.tx
            .send(
                Msg::Response {
                    id,
                    result: Ok(result),
                }
                .to_line(),
            )
            .unwrap();
    }

    #[test]
    fn the_proxy_names_the_usage_extension_of_each_agent() {
        let init = |meta: Value| json!({"agentCapabilities": {}, "_meta": {"v9": meta}});
        let claude = Capabilities::from_init(&init(json!({"claudeUsage": true, "codexUsage": false})));
        assert_eq!(claude.method, Some(CLAUDE_USAGE));
        let codex = Capabilities::from_init(&init(json!({"claudeUsage": false, "codexUsage": true})));
        assert_eq!(codex.method, Some(CODEX_USAGE));
        assert_eq!(Capabilities::from_init(&init(json!({}))).method, None);
        assert!(Capabilities::from_init(&json!({"agentCapabilities": {"quota": {}}})).quota);
    }

    #[tokio::test(start_paused = true)]
    async fn polls_only_the_selected_agent_every_ten_seconds() {
        let (tx, rx) = mpsc::channel();
        let emit = Emit::for_test(tx, tokio::runtime::Handle::current());
        let (a, mut a_wire) = pair();
        let (b, mut b_wire) = pair();
        let (a, _a_events) = AcpClient::new(a);
        let (b, _b_events) = AcpClient::new(b);
        let a_link = ProxyLink::new("localhost:1", "test").agent("Codex");
        let b_link = ProxyLink::new("localhost:2", "test").agent("Claude");
        tokio::spawn(poll(
            "a".into(),
            a_link.clone(),
            a,
            emit.clone(),
            Capabilities {
                quota: false,
                method: Some(CODEX_USAGE),
            },
        ));
        tokio::spawn(poll(
            "b".into(),
            b_link,
            b,
            emit.clone(),
            Capabilities {
                quota: true,
                method: None,
            },
        ));
        emit.focus.send_replace(Some("a".into()));

        let result = json!({"snapshot": {"windows": [], "resets": 2, "offer": null}});
        answer(&mut a_wire, CODEX_USAGE, result.clone()).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert!(matches!(
            rx.try_recv().unwrap(),
            Out::AgentUsage { thread, link, snapshot, .. } if thread == "a" && link == a_link && snapshot.resets == Some(2)
        ));
        tokio::time::advance(Duration::from_secs(9)).await;
        assert!(a_wire.rx.recv().now_or_never().is_none());
        assert!(b_wire.rx.recv().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        answer(&mut a_wire, CODEX_USAGE, result).await;

        emit.focus.send_replace(Some("b".into()));
        let quota = json!({"pools": [{"poolId": "plan", "meters": [{
            "meterId": "five_hour", "usedPercent": 35, "resetsAt": "2026-10-06T18:00:00Z"
        }]}]});
        answer(&mut b_wire, "quota/status", quota.clone()).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert!(rx.try_iter().any(|out| matches!(
            out, Out::AgentUsage { thread, snapshot, .. } if thread == "b"
                && snapshot.resets.is_none() && snapshot.windows[0].used == 0.35
                && snapshot.windows[0].resets_at == 1_791_309_600
        )));
        tokio::time::advance(INTERVAL).await;
        answer(&mut b_wire, "quota/status", quota).await;
        assert!(a_wire.rx.recv().now_or_never().is_none());
    }
}

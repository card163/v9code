//! The local Codex app-server owns authentication and redeems ChatGPT's earned resets.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, Command};
use v9_core::acp::Limit;
use v9_core::quota::{Claim, Offer, Outcome, ResetCredit, ResetGrant, UsageSnapshot};
use v9_core::rpc::Msg;
use v9_core::rpc::RpcError;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(rename = "type")]
    kind: String,
    email: Option<String>,
    plan_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    pub id: String,
    pub expires_at: Option<u64>,
    pub title: Option<String>,
    status: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credits {
    pub available_count: u64,
    credits: Option<Vec<Credit>>,
}

impl Credits {
    /// Each credit that can still be used, soonest to lapse first.
    pub fn grants(&self, now: u64) -> Vec<ResetGrant> {
        let mut held: Vec<&Credit> = self
            .credits
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|c| c.status == "available" && c.expires_at.is_none_or(|at| at > now))
            .collect();
        held.sort_by_key(|c| c.expires_at.unwrap_or(u64::MAX));
        held.into_iter()
            .map(|c| ResetGrant {
                title: c.title.clone().filter(|t| !t.is_empty()),
                left: 1,
                expires_at: c.expires_at,
                covers: Vec::new(),
                usable: true,
                needs_limit: false,
            })
            .collect()
    }

    pub fn next(&self, now: u64) -> Option<&Credit> {
        self.credits
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|c| {
                c.status == "available"
                    && !c.id.is_empty()
                    && c.expires_at.is_none_or(|at| at > now)
            })
            .min_by_key(|c| c.expires_at.unwrap_or(u64::MAX))
    }
}

#[derive(Debug)]
pub struct Snapshot {
    pub account: Account,
    pub credits: Option<Credits>,
    pub windows: Vec<Limit>,
}

#[derive(Clone, Debug)]
pub struct Redemption {
    pub account: Account,
    pub credit: Option<Credit>,
    pub key: uuid::Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingCli,
    SignIn,
    Unsupported,
    Failed,
    AccountChanged,
    Unconfirmed,
}

#[derive(Debug)]
pub struct Response {
    pub outcome: Option<Outcome>,
    pub snapshot: Result<Snapshot, Error>,
}

async fn run(program: &str, redeem: Option<Redemption>) -> Result<Response, Error> {
    let cwd = tempfile::tempdir().map_err(|_| Error::Failed)?;
    let mut child = start_server(program, cwd.path())?;
    let mut rpc = Rpc {
        input: child.stdin.take().ok_or(Error::Failed)?,
        output: BufReader::new(child.stdout.take().ok_or(Error::Failed)?).lines(),
        id: 0,
    };
    exchange(&mut rpc, redeem).await
}

fn start_server(adapter: &str, cwd: &Path) -> Result<Child, Error> {
    let executable = if cfg!(windows) { "codex.exe" } else { "codex" };
    let mut programs = Vec::new();
    if let Some(program) = std::env::var_os("CODEX_PATH").filter(|path| !path.is_empty()) {
        programs.push(PathBuf::from(program));
    } else {
        let adapter = Path::new(adapter);
        let adapter = if adapter.is_absolute() {
            Some(adapter.to_path_buf())
        } else {
            std::env::var_os("PATH").and_then(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join(adapter))
                    .find(|path| path.is_file())
            })
        };
        if let Some(adapter) = adapter {
            programs.push(adapter.with_file_name(executable));
            if let Ok(target) = adapter.canonicalize() {
                programs.push(target.with_file_name(executable));
                #[cfg(unix)]
                if let Some(bundled) = target.ancestors().find_map(|dir| {
                    let candidate = dir.join("node_modules/@openai/codex/bin/codex.js");
                    candidate.is_file().then_some(candidate)
                }) {
                    programs.push(bundled);
                }
            }
        }
        programs.push(executable.into());
        if cfg!(target_os = "macos") {
            programs.extend([
                "/opt/homebrew/bin/codex".into(),
                "/usr/local/bin/codex".into(),
                "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex".into(),
            ]);
        }
    }

    for program in programs {
        let mut command = Command::new(program);
        command
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for name in crate::workspace::SECRET_ENV {
            command.env_remove(name);
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Error::Failed),
        }
    }
    Err(Error::MissingCli)
}

async fn exchange(
    rpc: &mut Rpc<impl AsyncWrite + Unpin, impl AsyncBufRead + Unpin>,
    redeem: Option<Redemption>,
) -> Result<Response, Error> {
    rpc.request(
        "initialize",
        json!({"clientInfo": {
            "name": "v9_code", "title": "V9 Code", "version": env!("CARGO_PKG_VERSION"),
        }}),
    )
    .await?;
    rpc.send(Msg::Notification {
        method: "initialized".into(),
        params: json!({}),
    })
    .await?;

    let result = rpc
        .request("account/read", json!({"refreshToken": false}))
        .await?;
    let account: Account =
        serde_json::from_value(result["account"].clone()).map_err(|_| Error::SignIn)?;
    if account.kind != "chatgpt" {
        return Err(Error::SignIn);
    }
    let outcome = if let Some(redeem) = redeem {
        if !account
            .email
            .as_ref()
            .is_some_and(|email| !email.is_empty())
            || redeem.account != account
        {
            return Err(Error::AccountChanged);
        }
        let mut params = json!({"idempotencyKey": redeem.key.to_string()});
        if let Some(credit) = redeem.credit {
            params["creditId"] = json!(credit.id);
        }
        let result = rpc
            .request("account/rateLimitResetCredit/consume", params)
            .await
            .map_err(|e| {
                if e == Error::Unsupported {
                    e
                } else {
                    Error::Unconfirmed
                }
            })?;
        Some(serde_json::from_value(result["outcome"].clone()).map_err(|_| Error::Unconfirmed)?)
    } else {
        None
    };
    let snapshot = rpc
        .request("account/rateLimits/read", json!({}))
        .await
        .and_then(|v| {
            let credits = serde_json::from_value(v["rateLimitResetCredits"].clone())
                .map_err(|_| Error::Failed)?;
            Ok(Snapshot {
                account,
                credits,
                windows: windows(&v),
            })
        });
    Ok(Response { outcome, snapshot })
}

pub(crate) fn adapter(kind: &crate::Kind) -> Option<&str> {
    let crate::Kind::Local { program, .. } = kind else {
        return None;
    };
    let name = Path::new(program).file_name()?.to_str()?;
    let name = name.trim_end_matches(".exe").trim_end_matches(".cmd");
    matches!(name, "codex-acp").then_some(program)
}

#[derive(Default)]
pub(crate) struct Session {
    account: Option<(Account, uuid::Uuid)>,
}

impl Session {
    pub(crate) async fn request(
        &mut self,
        program: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let claim: Option<Claim> =
            serde_json::from_value(params.get("claim").cloned().unwrap_or_default())
                .map_err(|_| RpcError::new(-32602, "Invalid reset request"))?;
        let redeem = if let Some(claim) = claim {
            let (account, offer) = self
                .account
                .as_ref()
                .ok_or_else(|| rpc_error(Error::AccountChanged))?;
            if claim.account != offer.to_string() {
                return Err(rpc_error(Error::AccountChanged));
            }
            Some(Redemption {
                account: account.clone(),
                credit: claim.credit_id.map(|id| Credit {
                    id,
                    expires_at: None,
                    title: None,
                    status: String::new(),
                }),
                key: uuid::Uuid::parse_str(&claim.key)
                    .map_err(|_| RpcError::new(-32602, "Invalid redemption key"))?,
            })
        } else {
            None
        };
        let timeout_error = if redeem.is_some() {
            Error::Unconfirmed
        } else {
            Error::Failed
        };
        let response = tokio::time::timeout(Duration::from_secs(7), run(program, redeem))
            .await
            .map_err(|_| rpc_error(timeout_error))?
            .map_err(rpc_error)?;
        let snapshot = match response.snapshot {
            Ok(snapshot) => self.public_snapshot(snapshot),
            Err(_) if response.outcome.is_some() => UsageSnapshot::default(),
            Err(error) => return Err(rpc_error(error)),
        };
        Ok(json!({"snapshot": snapshot, "outcome": response.outcome}))
    }

    fn public_snapshot(&mut self, snapshot: Snapshot) -> UsageSnapshot {
        if self
            .account
            .as_ref()
            .is_none_or(|(account, _)| account != &snapshot.account)
        {
            self.account = Some((snapshot.account, uuid::Uuid::new_v4()));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let offer = snapshot
            .credits
            .as_ref()
            .filter(|credits| {
                credits.available_count > 0
                    && self.account.as_ref().is_some_and(|(account, _)| {
                        account
                            .email
                            .as_ref()
                            .is_some_and(|email| !email.is_empty())
                    })
            })
            .map(|credits| Offer {
                account: self.account.as_ref().unwrap().1.to_string(),
                credit: credits.next(now).map(|credit| ResetCredit {
                    id: credit.id.clone(),
                    title: credit.title.clone(),
                    expires_at: credit.expires_at,
                }),
            });
        let grants = snapshot
            .credits
            .as_ref()
            .map(|credits| credits.grants(now))
            .unwrap_or_default();
        UsageSnapshot {
            windows: snapshot.windows,
            resets: snapshot.credits.map(|credits| credits.available_count),
            offer,
            grants,
        }
    }
}

fn rpc_error(error: Error) -> RpcError {
    match error {
        Error::AccountChanged => {
            RpcError::new(v9_core::quota::ACCOUNT_CHANGED, "The Codex account changed")
        }
        Error::Unconfirmed => RpcError::new(
            v9_core::quota::UNCONFIRMED,
            "Codex did not confirm the reset",
        ),
        Error::MissingCli => RpcError::new(
            v9_core::quota::MISSING_CLI,
            "The agent host does not have Codex CLI",
        ),
        Error::SignIn => RpcError::new(v9_core::quota::SIGN_IN, "Codex sign-in required"),
        Error::Unsupported => RpcError::new(-32601, "Codex usage is unavailable"),
        Error::Failed => RpcError::internal("Could not read Codex usage"),
    }
}

fn windows(response: &Value) -> Vec<Limit> {
    let mut windows = Vec::new();
    let mut add = |bucket: &Value, primary: bool| {
        for (slot, fallback) in [("primary", "Current session"), ("secondary", "This week")] {
            let meter = &bucket[slot];
            let Some(used) = meter["usedPercent"].as_f64() else {
                continue;
            };
            let label = match meter["windowDurationMins"].as_u64() {
                Some(300) => "five_hour".into(),
                Some(10_080) => "seven_day".into(),
                Some(min) => format!("{min} min"),
                None => fallback.into(),
            };
            let window = if primary {
                label
            } else {
                let name = bucket["limitName"]
                    .as_str()
                    .or(bucket["limitId"].as_str())
                    .unwrap_or("Codex");
                format!("{name} · {label}")
            };
            windows.push(Limit {
                window,
                used: used / 100.0,
                resets_at: meter["resetsAt"].as_u64().unwrap_or(0),
            });
        }
    };
    add(&response["rateLimits"], true);
    if let Some(buckets) = response["rateLimitsByLimitId"].as_object() {
        let primary = response["rateLimits"]["limitId"]
            .as_str()
            .unwrap_or("codex");
        for (id, bucket) in buckets {
            if response["rateLimits"].is_null() || id != primary {
                add(bucket, id == primary);
            }
        }
    }
    windows
}

struct Rpc<W, R> {
    input: W,
    output: Lines<R>,
    id: u64,
}

impl<W: AsyncWrite + Unpin, R: AsyncBufRead + Unpin> Rpc<W, R> {
    async fn send(&mut self, msg: Msg) -> Result<(), Error> {
        let line = msg.to_line() + "\n";
        tokio::time::timeout(
            Duration::from_secs(15),
            self.input.write_all(line.as_bytes()),
        )
        .await
        .map_err(|_| Error::Failed)?
        .map_err(|_| Error::Failed)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        self.id += 1;
        let id = json!(self.id);
        self.send(Msg::Request {
            id: id.clone(),
            method: method.into(),
            params,
        })
        .await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(line) = self.output.next_line().await.map_err(|_| Error::Failed)? {
                if let Ok(Msg::Response { id: reply, result }) = Msg::parse(&line) {
                    if reply == id {
                        return result.map_err(|e| match e.code {
                            -32601 => Error::Unsupported,
                            _ => Error::Failed,
                        });
                    }
                }
            }
            Err(Error::Failed)
        })
        .await
        .map_err(|_| Error::Failed)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, split, DuplexStream, ReadHalf, WriteHalf};

    type TestRpc = Rpc<WriteHalf<DuplexStream>, BufReader<ReadHalf<DuplexStream>>>;

    fn wire() -> (TestRpc, TestRpc) {
        let (client, server) = duplex(4096);
        let rpc = |stream| {
            let (rx, tx) = split(stream);
            Rpc {
                input: tx,
                output: BufReader::new(rx).lines(),
                id: 0,
            }
        };
        (rpc(client), rpc(server))
    }

    async fn receive(server: &mut TestRpc) -> Msg {
        Msg::parse(&server.output.next_line().await.unwrap().unwrap()).unwrap()
    }

    async fn reply(server: &mut TestRpc, expected: &str, result: Value) -> Value {
        let Msg::Request { method, id, params } = receive(server).await else {
            panic!("expected {expected} request");
        };
        assert_eq!(method, expected);
        server
            .send(Msg::Response {
                id,
                result: Ok(result),
            })
            .await
            .unwrap();
        params
    }

    async fn sign_in(server: &mut TestRpc, email: &str) {
        reply(server, "initialize", json!({})).await;
        assert!(
            matches!(receive(server).await, Msg::Notification { method, .. } if method == "initialized")
        );
        reply(
            server,
            "account/read",
            json!({"account": {"type": "chatgpt", "email": email, "planType": "plus"}}),
        )
        .await;
    }

    #[tokio::test]
    async fn reset_offer_exposes_no_account_and_cannot_be_used_by_another_session() {
        let mut session = Session::default();
        let account = serde_json::from_value(json!({
            "type": "chatgpt", "email": "person@example.test", "planType": "plus"
        }))
        .unwrap();
        let public = session.public_snapshot(Snapshot {
            account,
            credits: Some(Credits {
                available_count: 1,
                credits: None,
            }),
            windows: Vec::new(),
        });
        assert_eq!(public.resets, Some(1));
        assert!(!serde_json::to_string(&public)
            .unwrap()
            .contains("person@example.test"));
        let offer = public.offer.unwrap();
        let error = Session::default()
            .request(
                "unused",
                json!({"claim": {
                    "account": offer.account, "key": uuid::Uuid::new_v4().to_string()
                }}),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, v9_core::quota::ACCOUNT_CHANGED);
    }

    #[test]
    fn describes_each_usable_credit_soonest_to_lapse_first() {
        let credits: Credits = serde_json::from_value(json!({
            "availableCount": 3,
            "credits": [
                {"id": "later", "status": "available", "expiresAt": 900, "title": "Bonus"},
                {"id": "expired", "status": "available", "expiresAt": 1},
                {"id": "used", "status": "redeemed", "expiresAt": 2000},
                {"id": "open", "status": "available", "title": ""},
                {"id": "next", "status": "available", "expiresAt": 500}
            ]
        }))
        .unwrap();
        let grants = credits.grants(100);
        let expiries: Vec<_> = grants.iter().map(|g| g.expires_at).collect();
        assert_eq!(expiries, [Some(500), Some(900), None]);
        assert_eq!(grants[1].title.as_deref(), Some("Bonus"));
        assert_eq!(grants[2].title, None);
        assert!(grants.iter().all(|g| g.left == 1 && g.usable && !g.needs_limit));
    }

    #[tokio::test]
    async fn reads_reset_count_and_retries_the_same_redemption() {
        let (mut client, mut server) = wire();
        let (read, ()) = tokio::join!(exchange(&mut client, None), async {
            sign_in(&mut server, "person@example.test").await;
            reply(
                &mut server,
                "account/rateLimits/read",
                json!({"rateLimitResetCredits": {
                    "availableCount": 2,
                    "credits": [
                        {"id": "expired", "status": "available", "expiresAt": 1},
                        {"id": "later", "status": "available", "expiresAt": 900},
                        {"id": "next", "status": "available", "expiresAt": 500}
                    ]
                }}),
            )
            .await;
        });
        let snapshot = read.unwrap().snapshot.unwrap();
        let credits = snapshot.credits.unwrap();
        assert_eq!(credits.available_count, 2);
        let key = uuid::Uuid::new_v4();
        let attempt = Redemption {
            account: snapshot.account,
            credit: credits.next(100).cloned(),
            key,
        };
        let expected = json!({"creditId": "next", "idempotencyKey": key.to_string()});

        let (mut client, mut server) = wire();
        let first_expected = expected.clone();
        let (first, ()) = tokio::join!(exchange(&mut client, Some(attempt.clone())), async move {
            sign_in(&mut server, "person@example.test").await;
            let Msg::Request { method, params, .. } = receive(&mut server).await else {
                panic!("expected redemption");
            };
            assert_eq!(method, "account/rateLimitResetCredit/consume");
            assert_eq!(params, first_expected);
            // Drop the connection after the request was received.
        });
        assert_eq!(first.unwrap_err(), Error::Unconfirmed);

        let (mut client, mut server) = wire();
        let (retried, ()) = tokio::join!(exchange(&mut client, Some(attempt.clone())), async {
            sign_in(&mut server, "person@example.test").await;
            let params = reply(
                &mut server,
                "account/rateLimitResetCredit/consume",
                json!({"outcome": "alreadyRedeemed"}),
            )
            .await;
            assert_eq!(params, expected);
            reply(
                &mut server,
                "account/rateLimits/read",
                json!({"rateLimitResetCredits": {"availableCount": 0}}),
            )
            .await;
        });
        let retried = retried.unwrap();
        assert!(matches!(retried.outcome, Some(Outcome::AlreadyRedeemed)));
        assert_eq!(
            retried.snapshot.unwrap().credits.unwrap().available_count,
            0
        );

        let (mut client, mut server) = wire();
        let (switched, ()) = tokio::join!(exchange(&mut client, Some(attempt)), async {
            sign_in(&mut server, "other@example.test").await;
        });
        assert_eq!(switched.unwrap_err(), Error::AccountChanged);
    }
}

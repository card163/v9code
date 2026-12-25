//! Claude Code's login lives on the agent host. The proxy reads the account's usage and redeems its
//! free limit resets there, with the same requests Claude Code makes, so no token reaches the client.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use v9_core::acp::Limit;
use v9_core::quota::{Claim, Offer, Outcome, ResetCredit, ResetGrant, UsageSnapshot};
use v9_core::rpc::RpcError;

const BASE: &str = "https://api.anthropic.com";
const PROGRAM: &str = "cedar_ember";
/// The Claude Code release these requests mirror. The service offers free resets to its CLI only.
const CLI_VERSION: &str = "2.1.333";
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The usage endpoint limits how often it answers (a 429 with `Retry-After`), so the client's
/// frequent checks are served from the last reading and the account is asked once a minute.
const REFRESH: Duration = Duration::from_secs(60);
/// How long an older reading is shown when the account cannot be asked.
const STALE: Duration = Duration::from_secs(15 * 60);
/// (usage field, name shown before the window, if any)
const WINDOWS: [(&str, &str); 4] = [
    ("five_hour", ""),
    ("seven_day", ""),
    ("seven_day_opus", "Opus"),
    ("seven_day_sonnet", "Sonnet"),
];
/// Reasons the service gives for an account that holds no free reset (as opposed to a client it
/// cannot judge, such as an outdated CLI version).
const NONE_HELD: [&str; 7] = ["no_grant", "config_off", "tier", "seat", "mobile", "tenure", "other_experiment"];

pub(crate) fn adapter(kind: &crate::Kind) -> bool {
    let crate::Kind::Local { program, .. } = kind else {
        return false;
    };
    let name = std::path::Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let name = name.trim_end_matches(".exe").trim_end_matches(".cmd");
    matches!(name, "claude-agent-acp" | "claude-code-acp")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    SignIn,
    AccountChanged,
    Unconfirmed,
    Failed,
    /// The service asked to wait this many seconds.
    Limited(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Login {
    token: String,
    expires_ms: u64,
    account: Option<String>,
    org: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn parse_login(text: &str, now_ms: u64) -> Result<Login, Error> {
    let value: Value = serde_json::from_str(text).map_err(|_| Error::SignIn)?;
    let oauth = &value["claudeAiOauth"];
    let token = oauth["accessToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or(Error::SignIn)?;
    let profile = oauth["scopes"]
        .as_array()
        .is_some_and(|scopes| scopes.iter().any(|s| s == "user:profile"));
    let expires_ms = oauth["expiresAt"].as_u64().unwrap_or(0);
    // Claude Code renews the token while it runs; this never rotates the refresh token itself.
    if !profile || expires_ms <= now_ms.saturating_add(30_000) {
        return Err(Error::SignIn);
    }
    let id = |key: &str| oauth[key].as_str().filter(|s| is_id(s)).map(String::from);
    Ok(Login {
        token: token.into(),
        expires_ms,
        account: id("accountUuid"),
        org: id("organizationUuid"),
    })
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `[a-z0-9_-]{1,40}` for a grant, `[A-Za-z0-9_-]{1,64}` for a request.
fn is_token(text: &str, upper: bool, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text.bytes().all(|b| {
            b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-' || b == b'_' || (upper && b.is_ascii_uppercase())
        })
}

fn credential_files() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return vec![PathBuf::from(dir).join(".credentials.json")];
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(|h| vec![PathBuf::from(h).join(".claude").join(".credentials.json")])
        .unwrap_or_default()
}

struct Reply {
    status: u16,
    body: Value,
    retry_after: Option<u64>,
}

struct Ids {
    account: String,
    org: String,
}

pub(crate) struct Api {
    base: String,
    login: Login,
}

impl Api {
    pub(crate) fn from_host() -> Result<Api, Error> {
        let file = credential_files()
            .into_iter()
            .find(|f| f.is_file())
            .ok_or(Error::SignIn)?;
        let text = std::fs::read_to_string(file).map_err(|_| Error::SignIn)?;
        Ok(Api {
            base: BASE.into(),
            login: parse_login(&text, now_ms())?,
        })
    }

    fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, Error> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(CALL_TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.login.token))
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", format!("claude-cli/{CLI_VERSION} (external, cli)"))
            .header("x-app", "cli")
            .header("Accept", "application/json");
        let request = match body {
            Some(body) => request
                .header("Content-Type", "application/json")
                .body(body.to_string()),
            None => request.body(String::new()),
        }
        .map_err(|_| Error::Failed)?;
        let mut response = agent.run(request).map_err(|e| {
            crate::log!("claude usage: {method} {path} failed: {e}");
            Error::Failed
        })?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let text = response.body_mut().read_to_string().map_err(|e| {
            crate::log!("claude usage: {method} {path} answered {status} but the body was unreadable: {e}");
            Error::Failed
        })?;
        Ok(Reply {
            status,
            body: serde_json::from_str(&text).unwrap_or(Value::Null),
            retry_after,
        })
    }

    fn get(&self, path: &str) -> Result<Value, Error> {
        let reply = self.send("GET", path, None)?;
        match reply.status {
            401 | 403 => Err(Error::SignIn),
            200..=299 => Ok(reply.body),
            429 => {
                crate::log!("claude usage: GET {path} was rate limited (retry after {:?}s)", reply.retry_after);
                Err(Error::Limited(reply.retry_after.unwrap_or(120)))
            }
            status => {
                crate::log!("claude usage: GET {path} answered {status}");
                Err(Error::Failed)
            }
        }
    }

    fn ids(&self) -> Result<Ids, Error> {
        if let (Some(account), Some(org)) = (&self.login.account, &self.login.org) {
            return Ok(Ids {
                account: account.clone(),
                org: org.clone(),
            });
        }
        let profile = self.get("/api/oauth/profile")?;
        let id = |key: &str| {
            profile[key]["uuid"]
                .as_str()
                .filter(|s| is_id(s))
                .map(String::from)
                .ok_or(Error::Failed)
        };
        Ok(Ids {
            account: id("account")?,
            org: id("organization")?,
        })
    }

    fn claim(&self, org: &str, grant: &str, request: &str) -> Result<Outcome, Error> {
        let body = json!({"program": PROGRAM, "grant_id": grant, "request_id": request});
        let reply = self
            .send("POST", &format!("/api/organizations/{org}/reset_rate_limits"), Some(&body))
            .map_err(|_| Error::Unconfirmed)?;
        if matches!(reply.status, 401 | 403) {
            return Err(Error::SignIn);
        }
        outcome(reply.body["result"].as_str()).ok_or(Error::Unconfirmed)
    }
}

fn outcome(result: Option<&str>) -> Option<Outcome> {
    Some(match result? {
        "reset" => Outcome::Reset,
        "already_used" => Outcome::AlreadyRedeemed,
        "not_limited" => Outcome::NothingToReset,
        "cooldown" => Outcome::Cooldown,
        "ineligible" | "unavailable" => Outcome::NoCredit,
        _ => return None,
    })
}

#[derive(Clone, Debug)]
struct Grant {
    id: String,
    label: Option<String>,
    left: u64,
    ends_at: Option<u64>,
    paused: bool,
    usable_now: bool,
    needs_limit: bool,
    /// The limits it restores, as the service names them.
    clears: Vec<String>,
}

#[derive(Clone, Debug)]
struct Status {
    eligible: bool,
    reason: Option<String>,
    grants: Vec<Grant>,
    next: Option<String>,
}

struct Reading {
    account: String,
    windows: Vec<Limit>,
    status: Option<Status>,
}

fn seconds(text: &Value) -> Option<u64> {
    let at = chrono::DateTime::parse_from_rfc3339(text.as_str()?).ok()?;
    u64::try_from(at.timestamp()).ok()
}

fn windows(usage: &Value) -> Vec<Limit> {
    WINDOWS
        .iter()
        .filter_map(|(field, name)| {
            let used = usage[field]["utilization"].as_f64()?;
            let window = if name.is_empty() {
                (*field).to_string()
            } else {
                format!("{name} · seven_day")
            };
            Some(Limit {
                window,
                used: (used / 100.0).clamp(0.0, 1.0),
                resets_at: seconds(&usage[field]["resets_at"]).unwrap_or(0),
            })
        })
        .collect()
}

fn status(block: &Value) -> Option<Status> {
    let eligible = block["eligible"].as_bool()?;
    let grants = block["grants"]
        .as_array()
        .map(|grants| {
            grants
                .iter()
                .filter_map(|g| {
                    Some(Grant {
                        id: g["id"].as_str().filter(|id| is_token(id, false, 40))?.into(),
                        label: g["label"].as_str().filter(|l| !l.is_empty()).map(String::from),
                        left: g["resets_left"].as_u64()?,
                        ends_at: seconds(&g["ends_at"]),
                        paused: g["paused"].as_bool().unwrap_or(false),
                        usable_now: g["usable_now"].as_bool().unwrap_or(false),
                        needs_limit: g["use_requires_limit"].as_bool().unwrap_or(false),
                        clears: g["clears"]
                            .as_array()
                            .map(|c| c.iter().filter_map(|c| c.as_str().map(String::from)).collect())
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Status {
        eligible,
        reason: block["ineligible_reason"].as_str().map(String::from),
        grants,
        next: block["next_grant_id"].as_str().map(String::from),
    })
}

struct Redeem {
    /// The account the offer was made for.
    account: String,
    grant: String,
    key: String,
}

struct Response {
    outcome: Option<Outcome>,
    reading: Result<Reading, Error>,
}

fn exchange(api: &Api, redeem: Option<&Redeem>) -> Result<Response, Error> {
    let ids = api.ids()?;
    let outcome = match redeem {
        Some(redeem) => {
            if redeem.account != ids.account {
                return Err(Error::AccountChanged);
            }
            Some(api.claim(&ids.org, &redeem.grant, &redeem.key)?)
        }
        None => None,
    };
    // after a claim the reading must be new, or the offer would linger
    let reading = read(api, &ids, outcome.is_some());
    Ok(Response { outcome, reading })
}

struct Cached {
    fetched: Option<Instant>,
    /// The service asked us to wait until then.
    blocked_until: Instant,
    held: Option<(Vec<Limit>, Option<Status>)>,
}

/// What was read for each account, shared by every session of this proxy.
static CACHE: Mutex<BTreeMap<String, Cached>> = Mutex::new(BTreeMap::new());

fn read(api: &Api, ids: &Ids, force: bool) -> Result<Reading, Error> {
    read_at(api, ids, force, Instant::now())
}

fn read_at(api: &Api, ids: &Ids, force: bool, now: Instant) -> Result<Reading, Error> {
    let key = format!("{}|{}", api.base, ids.account);
    let reading = |(windows, status): &(Vec<Limit>, Option<Status>)| Reading {
        account: ids.account.clone(),
        windows: windows.clone(),
        status: status.clone(),
    };
    {
        let cache = CACHE.lock().unwrap();
        if let Some(cached) = cache.get(&key) {
            let blocked = now < cached.blocked_until;
            let fresh = cached.fetched.is_some_and(|at| now < at + REFRESH);
            match (&cached.held, blocked || (fresh && !force)) {
                (Some(held), true) => return Ok(reading(held)),
                (None, true) if blocked => return Err(Error::Failed),
                _ => {}
            }
        }
    }
    let asked = api.get("/api/oauth/usage?cedar_ember=1&skip_spend=1");
    let mut cache = CACHE.lock().unwrap();
    if cache.len() > 16 && !cache.contains_key(&key) {
        cache.clear();
    }
    let cached = cache.entry(key).or_insert(Cached {
        fetched: None,
        blocked_until: now,
        held: None,
    });
    match asked {
        Ok(usage) => {
            let held = (windows(&usage), status(&usage["cedar_ember"]));
            *cached = Cached {
                fetched: Some(now),
                blocked_until: now,
                held: Some(held),
            };
            Ok(reading(cached.held.as_ref().unwrap()))
        }
        Err(Error::SignIn) => Err(Error::SignIn),
        Err(error) => {
            if let Error::Limited(wait) = error {
                cached.blocked_until = now + Duration::from_secs(wait.clamp(10, 900));
            }
            match (&cached.held, cached.fetched) {
                (Some(held), Some(at)) if now < at + STALE => Ok(reading(held)),
                _ => Err(Error::Failed),
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Session {
    /// The account last read, and the opaque id offered for it.
    account: Option<(String, uuid::Uuid)>,
}

impl Session {
    pub(crate) async fn request(&mut self, params: Value) -> Result<Value, RpcError> {
        self.request_with(params, Api::from_host).await
    }

    async fn request_with(
        &mut self,
        params: Value,
        api: impl FnOnce() -> Result<Api, Error> + Send + 'static,
    ) -> Result<Value, RpcError> {
        let claim: Option<Claim> =
            serde_json::from_value(params.get("claim").cloned().unwrap_or_default())
                .map_err(|_| RpcError::new(-32602, "Invalid reset request"))?;
        let redeem = match claim {
            Some(claim) => {
                let (account, offer) = self
                    .account
                    .as_ref()
                    .ok_or_else(|| rpc_error(Error::AccountChanged))?;
                if claim.account != offer.to_string() {
                    return Err(rpc_error(Error::AccountChanged));
                }
                let invalid = || RpcError::new(-32602, "Invalid reset request");
                let grant = claim
                    .credit_id
                    .filter(|grant| is_token(grant, false, 40))
                    .ok_or_else(invalid)?;
                if !is_token(&claim.key, true, 64) {
                    return Err(invalid());
                }
                Some(Redeem {
                    account: account.clone(),
                    grant,
                    key: claim.key,
                })
            }
            None => None,
        };
        let claiming = redeem.is_some();
        let unanswered = if claiming { Error::Unconfirmed } else { Error::Failed };
        let job = tokio::task::spawn_blocking(move || exchange(&api()?, redeem.as_ref()));
        let response = tokio::time::timeout(Duration::from_secs(12), job)
            .await
            .map_err(|_| rpc_error(unanswered))?
            .map_err(|_| rpc_error(Error::Failed))?
            .map_err(rpc_error)?;
        let snapshot = match response.reading {
            Ok(reading) => self.public(reading, now_ms() / 1000),
            Err(_) if response.outcome.is_some() => UsageSnapshot::default(),
            Err(error) => return Err(rpc_error(error)),
        };
        Ok(json!({"snapshot": snapshot, "outcome": response.outcome}))
    }

    fn public(&mut self, reading: Reading, now: u64) -> UsageSnapshot {
        if self
            .account
            .as_ref()
            .is_none_or(|(account, _)| *account != reading.account)
        {
            self.account = Some((reading.account, uuid::Uuid::new_v4()));
        }
        let opaque = self.account.as_ref().map(|(_, id)| id.to_string());
        let (resets, offer, grants) = match &reading.status {
            None => (None, None, Vec::new()),
            Some(status) if !status.eligible => {
                let known = status
                    .reason
                    .as_deref()
                    .is_some_and(|reason| NONE_HELD.contains(&reason));
                (known.then_some(0), None, Vec::new())
            }
            Some(status) => {
                let held: Vec<&Grant> = status
                    .grants
                    .iter()
                    .filter(|g| !g.paused && g.left > 0 && g.ends_at.is_none_or(|at| at > now))
                    .collect();
                let usable = held
                    .iter()
                    .filter(|g| g.usable_now)
                    .min_by_key(|g| (status.next.as_deref() != Some(g.id.as_str()), g.ends_at.unwrap_or(u64::MAX)));
                let offer = usable.zip(opaque).map(|(grant, account)| Offer {
                    account,
                    credit: Some(ResetCredit {
                        id: grant.id.clone(),
                        title: grant.label.clone(),
                        expires_at: grant.ends_at,
                    }),
                });
                let grants = held
                    .iter()
                    .map(|g| ResetGrant {
                        title: g.label.clone(),
                        left: g.left,
                        expires_at: g.ends_at,
                        covers: covers(&g.clears),
                        usable: g.usable_now,
                        needs_limit: g.needs_limit,
                    })
                    .collect();
                (Some(held.iter().map(|g| g.left).sum()), offer, grants)
            }
        };
        UsageSnapshot {
            windows: reading.windows,
            resets,
            offer,
            grants,
        }
    }
}

/// The limits the client names, from the service's list (its other limits have no name here).
fn covers(clears: &[String]) -> Vec<String> {
    let mut covered: Vec<String> = Vec::new();
    for clear in clears {
        let name = match clear.as_str() {
            "five_hour" => "five_hour",
            "seven_day" | "seven_day_overage_included" => "seven_day",
            "seven_day_opus" => "Opus · seven_day",
            "seven_day_sonnet" => "Sonnet · seven_day",
            _ => continue,
        };
        if !covered.iter().any(|c| c == name) {
            covered.push(name.into());
        }
    }
    covered
}

fn rpc_error(error: Error) -> RpcError {
    match error {
        Error::AccountChanged => {
            RpcError::new(v9_core::quota::ACCOUNT_CHANGED, "The Claude account changed")
        }
        Error::Unconfirmed => RpcError::new(
            v9_core::quota::UNCONFIRMED,
            "Claude did not confirm the reset",
        ),
        Error::SignIn => RpcError::new(v9_core::quota::SIGN_IN, "Claude sign-in required"),
        Error::Failed | Error::Limited(_) => RpcError::internal("Could not read Claude usage"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const FUTURE: &str = "2099-01-01T00:00:00+00:00";

    fn usage(grants: Value) -> String {
        json!({
            "five_hour": {"utilization": 13.0, "resets_at": "2026-12-25T10:20:00+00:00"},
            "seven_day": {"utilization": 43.0, "resets_at": "2026-12-29T04:00:00+00:00"},
            "seven_day_opus": null,
            "cedar_ember": {
                "eligible": true, "ineligible_reason": null, "grants": grants,
                "next_grant_id": "full-reset-2612"
            }
        })
        .to_string()
    }

    fn one_grant() -> Value {
        json!([{
            "id": "full-reset-2612", "label": "One full limit reset (December 2026)",
            "resets_total": 1, "resets_left": 1, "ends_at": FUTURE,
            "clears": ["five_hour", "seven_day", "seven_day_overage_included", "seven_day_cowork"],
            "paused": false, "usable_now": true, "use_requires_limit": false
        }])
    }

    /// Answers each connection with the next scripted reply (`None` drops it unanswered), and
    /// records what was asked.
    fn serve(script: Vec<Option<(u16, String)>>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for reply in script {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut raw = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    raw.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if n == 0 { break } else { continue }
                    };
                    let wanted = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                        .unwrap_or(0usize);
                    if body.len() >= wanted || n == 0 {
                        break;
                    }
                }
                seen.lock().unwrap().push(String::from_utf8_lossy(&raw).to_string());
                if let Some((status, body)) = reply {
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nRetry-After: 120\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body.as_bytes());
                }
            }
        });
        (base, log)
    }

    fn api(base: &str, account: &str) -> Api {
        Api {
            base: base.into(),
            login: Login {
                token: "secret-token".into(),
                expires_ms: u64::MAX,
                account: Some(account.into()),
                org: Some("org-1".into()),
            },
        }
    }

    fn claim(snapshot: &Value, key: &str) -> Value {
        let offer = &snapshot["snapshot"]["offer"];
        json!({"claim": {"account": offer["account"], "credit_id": offer["credit"]["id"], "key": key}})
    }

    #[tokio::test]
    async fn reads_windows_and_the_usable_free_reset_without_exposing_the_account() {
        let (base, log) = serve(vec![Some((200, usage(one_grant())))]);
        let mut session = Session::default();
        let reply = session
            .request_with(json!({}), move || Ok(api(&base, "acct-1")))
            .await
            .unwrap();
        let snapshot = &reply["snapshot"];
        assert_eq!(snapshot["resets"], 1);
        assert_eq!(snapshot["windows"][0]["window"], "five_hour");
        assert_eq!(snapshot["windows"][0]["used"], 0.13);
        assert_eq!(snapshot["windows"][1]["window"], "seven_day");
        assert_eq!(snapshot["windows"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["offer"]["credit"]["id"], "full-reset-2612");
        assert_eq!(snapshot["offer"]["credit"]["title"], "One full limit reset (December 2026)");
        assert_eq!(snapshot["offer"]["credit"]["expires_at"], 4_070_908_800u64);
        assert_eq!(
            snapshot["grants"],
            json!([{
                "title": "One full limit reset (December 2026)", "left": 1,
                "expires_at": 4_070_908_800u64, "covers": ["five_hour", "seven_day"],
                "usable": true, "needs_limit": false
            }])
        );
        let text = reply.to_string();
        assert!(!text.contains("acct-1") && !text.contains("org-1") && !text.contains("secret-token"));

        let asked = log.lock().unwrap()[0].to_lowercase();
        assert!(asked.starts_with("get /api/oauth/usage?cedar_ember=1&skip_spend=1 "));
        assert!(asked.contains("authorization: bearer secret-token"));
        assert!(asked.contains("(external, cli)"));
    }

    #[tokio::test]
    async fn redeems_once_when_the_answer_is_lost_and_retried() {
        let (base, log) = serve(vec![
            Some((200, usage(one_grant()))),
            None,
            Some((200, json!({"result": "already_used", "resets_left": 0}).to_string())),
            Some((200, usage(json!([])))),
        ]);
        let mut session = Session::default();
        let read = {
            let base = base.clone();
            session
                .request_with(json!({}), move || Ok(api(&base, "acct-1")))
                .await
                .unwrap()
        };
        let attempt = claim(&read, "11111111-2222-3333-4444-555555555555");

        let lost = {
            let base = base.clone();
            session
                .request_with(attempt.clone(), move || Ok(api(&base, "acct-1")))
                .await
                .unwrap_err()
        };
        assert_eq!(lost.code, v9_core::quota::UNCONFIRMED);

        let retried = session
            .request_with(attempt, move || Ok(api(&base, "acct-1")))
            .await
            .unwrap();
        assert_eq!(retried["outcome"], "alreadyRedeemed");
        assert_eq!(retried["snapshot"]["resets"], 0);
        assert!(retried["snapshot"]["offer"].is_null());

        let log = log.lock().unwrap();
        let (first, second) = (&log[1], &log[2]);
        for post in [first, second] {
            assert!(post.starts_with("POST /api/organizations/org-1/reset_rate_limits "));
            let body: Value = serde_json::from_str(post.split("\r\n\r\n").nth(1).unwrap()).unwrap();
            assert_eq!(
                body,
                json!({
                    "program": "cedar_ember", "grant_id": "full-reset-2612",
                    "request_id": "11111111-2222-3333-4444-555555555555"
                })
            );
        }
    }

    #[tokio::test]
    async fn a_reset_clears_the_offer() {
        let (base, _) = serve(vec![
            Some((200, usage(one_grant()))),
            Some((200, json!({"result": "reset", "resets_left": 0}).to_string())),
            Some((200, usage(json!([])))),
        ]);
        let mut session = Session::default();
        let read = {
            let base = base.clone();
            session.request_with(json!({}), move || Ok(api(&base, "acct-1"))).await.unwrap()
        };
        let done = session
            .request_with(claim(&read, "abc"), move || Ok(api(&base, "acct-1")))
            .await
            .unwrap();
        assert_eq!(done["outcome"], "reset");
        assert_eq!(done["snapshot"]["resets"], 0);
    }

    #[tokio::test]
    async fn another_account_or_session_cannot_use_the_offer() {
        let (base, log) = serve(vec![Some((200, usage(one_grant())))]);
        let mut session = Session::default();
        let read = {
            let base = base.clone();
            session.request_with(json!({}), move || Ok(api(&base, "acct-1"))).await.unwrap()
        };
        let attempt = claim(&read, "abc");
        let switched = session
            .request_with(attempt.clone(), move || Ok(api(&base, "acct-2")))
            .await
            .unwrap_err();
        assert_eq!(switched.code, v9_core::quota::ACCOUNT_CHANGED);
        assert_eq!(log.lock().unwrap().len(), 1, "nothing was sent for the other account");

        let stranger = Session::default()
            .request_with(attempt, || Err(Error::Failed))
            .await
            .unwrap_err();
        assert_eq!(stranger.code, v9_core::quota::ACCOUNT_CHANGED);
    }

    #[tokio::test]
    async fn frequent_checks_are_served_from_the_last_reading() {
        let (base, log) = serve(vec![Some((200, usage(one_grant())))]);
        let mut session = Session::default();
        for _ in 0..3 {
            let base = base.clone();
            let reply = session
                .request_with(json!({}), move || Ok(api(&base, "acct-1")))
                .await
                .unwrap();
            assert_eq!(reply["snapshot"]["resets"], 1);
        }
        assert_eq!(log.lock().unwrap().len(), 1, "the account is asked once a minute");
    }

    #[test]
    fn a_rate_limit_keeps_the_last_reading_and_waits_as_told() {
        let (base, log) = serve(vec![
            Some((200, usage(one_grant()))),
            Some((429, json!({"error": {"type": "rate_limit_error"}}).to_string())),
            Some((200, usage(json!([])))),
        ]);
        let api = api(&base, "acct-1");
        let ids = Ids { account: "acct-1".into(), org: "org-1".into() };
        let start = Instant::now();
        let first = read_at(&api, &ids, false, start).unwrap();
        assert_eq!(first.status.unwrap().grants.len(), 1);

        // a minute on, the refresh is refused: the last reading stays
        let refused = read_at(&api, &ids, false, start + Duration::from_secs(61)).unwrap();
        assert_eq!(refused.status.unwrap().grants.len(), 1);
        // while it waits (120 s as told), nothing is asked
        let waiting = read_at(&api, &ids, true, start + Duration::from_secs(150)).unwrap();
        assert_eq!(waiting.status.unwrap().grants.len(), 1);
        assert_eq!(log.lock().unwrap().len(), 2);

        // after the wait the account is asked again
        let renewed = read_at(&api, &ids, false, start + Duration::from_secs(190)).unwrap();
        assert!(renewed.status.unwrap().grants.is_empty());
        assert_eq!(log.lock().unwrap().len(), 3);
    }

    #[test]
    fn accounts_without_a_free_reset_are_told_apart_from_unknown_ones() {
        let reading = |reason: &str| Reading {
            account: "a".into(),
            windows: Vec::new(),
            status: status(&json!({"eligible": false, "ineligible_reason": reason})),
        };
        let mut session = Session::default();
        let none = session.public(reading("no_grant"), 0);
        assert_eq!((none.resets, none.offer), (Some(0), None));
        let unknown = session.public(reading("surface"), 0);
        assert_eq!((unknown.resets, unknown.offer), (None, None));
    }

    #[test]
    fn an_expired_or_paused_grant_is_not_offered() {
        let grants = json!([
            {"id": "old", "resets_left": 1, "ends_at": "2020-01-01T00:00:00+00:00", "usable_now": true},
            {"id": "held", "resets_left": 1, "ends_at": FUTURE, "paused": true, "usable_now": true},
            {"id": "later", "resets_left": 2, "ends_at": FUTURE, "usable_now": false}
        ]);
        let mut session = Session::default();
        let snapshot = session.public(
            Reading {
                account: "a".into(),
                windows: Vec::new(),
                status: status(&json!({"eligible": true, "grants": grants})),
            },
            1_800_000_000,
        );
        assert_eq!(snapshot.resets, Some(2));
        assert!(snapshot.offer.is_none());
        assert_eq!(snapshot.grants.len(), 1, "only the grant that is neither expired nor paused is described");
        assert_eq!((snapshot.grants[0].left, snapshot.grants[0].usable), (2, false));
    }

    #[test]
    fn reads_the_login_only_while_it_is_usable() {
        let login = |expires: u64, scopes: Value| {
            json!({"claudeAiOauth": {
                "accessToken": "t", "expiresAt": expires, "scopes": scopes,
                "accountUuid": "acct-1", "organizationUuid": "org-1"
            }})
            .to_string()
        };
        let ok = parse_login(&login(10_000_000, json!(["user:inference", "user:profile"])), 1_000).unwrap();
        assert_eq!((ok.account.as_deref(), ok.org.as_deref()), (Some("acct-1"), Some("org-1")));
        assert_eq!(parse_login(&login(1_000, json!(["user:profile"])), 1_000), Err(Error::SignIn));
        assert_eq!(parse_login(&login(10_000_000, json!(["user:inference"])), 1_000), Err(Error::SignIn));
        assert_eq!(parse_login("{}", 0), Err(Error::SignIn));
    }

    #[test]
    fn names_the_adapter_by_its_program() {
        let local = |program: &str| crate::Kind::Local { program: program.into(), args: Vec::new() };
        assert!(adapter(&local("/usr/local/bin/claude-agent-acp")));
        assert!(adapter(&local("claude-code-acp.cmd")));
        assert!(!adapter(&local("codex-acp")));
    }
}

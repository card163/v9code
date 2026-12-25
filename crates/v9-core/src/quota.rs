//! V9's usage extensions supplement the ACP quota protocol with free resets. The proxy reads the
//! account on the agent host and answers with the same shapes for every agent.

use serde::{Deserialize, Serialize};

use crate::acp::Limit;

pub const CODEX_USAGE: &str = "v9/codex_usage";
pub const CLAUDE_USAGE: &str = "v9/claude_usage";
pub const ACCOUNT_CHANGED: i64 = -32120;
pub const UNCONFIRMED: i64 = -32121;
pub const MISSING_CLI: i64 = -32122;
pub const SIGN_IN: i64 = -32123;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct UsageSnapshot {
    pub windows: Vec<Limit>,
    pub resets: Option<u64>,
    pub offer: Option<Offer>,
    /// The free resets the account holds, described one by one.
    #[serde(default)]
    pub grants: Vec<ResetGrant>,
}

/// One free reset (or a batch of them) as the agent's service describes it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct ResetGrant {
    pub title: Option<String>,
    /// How many resets it still holds.
    pub left: u64,
    /// When it lapses, unix seconds.
    pub expires_at: Option<u64>,
    /// The limits it restores ("five_hour", "seven_day", "seven_day_opus", ...); empty when unknown.
    #[serde(default)]
    pub covers: Vec<String>,
    /// It can be used now.
    pub usable: bool,
    /// It can only be used once a limit has been reached.
    #[serde(default)]
    pub needs_limit: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Offer {
    /// Opaque identifier scoped to the proxy session. The account stays on the agent host.
    pub account: String,
    pub credit: Option<ResetCredit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ResetCredit {
    pub id: String,
    pub title: Option<String>,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Claim {
    pub account: String,
    pub credit_id: Option<String>,
    pub key: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Reset,
    AlreadyRedeemed,
    NothingToReset,
    NoCredit,
    /// The account was reset a moment ago; try again shortly.
    Cooldown,
}

#[derive(Debug, Deserialize)]
pub struct ResetResponse {
    pub snapshot: UsageSnapshot,
    pub outcome: Option<Outcome>,
}

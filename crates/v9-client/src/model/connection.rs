//! Where agents are (connections), the folders of a project, and the account quota an agent reports.

use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    /// `host:port` or a `ws://` URL.
    pub address: String,
    pub token: String,
    /// Agent name on the proxy; empty uses the proxy's default.
    pub agent: String,
    /// Set for a connection the platform provides (its id there). Its address and token come from the
    /// platform, are never shown, and cannot be edited.
    #[serde(default)]
    pub preset: Option<u64>,
}

impl Connection {
    pub fn is_preset(&self) -> bool {
        self.preset.is_some()
    }
}

pub use v9_core::acp::Limit as QuotaWindow;

/// Seconds the local clock is ahead of UTC.
pub fn local_offset() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        // `date +%z` -> "+0800"; where it is not there, UTC
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|z| {
                let z = z.trim();
                let sign = if z.starts_with('-') { -1 } else { 1 };
                let n: i64 = z.get(1..)?.parse().ok()?;
                Some(sign * ((n / 100) * 3600 + (n % 100) * 60))
            })
            .unwrap_or(0)
    })
}

/// The day number (days since 1970) where the user is: the local clock, not UTC.
pub fn local_day() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    ((now + local_offset()).max(0) / 86_400) as u64
}

impl Connection {
    pub fn link(&self) -> ProxyLink {
        ProxyLink::new(self.address.clone(), self.token.clone()).agent(self.agent.clone())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Directory on the machine the agent runs on.
    pub path: String,
    /// Further folders of the same project (the first one is `path`).
    #[serde(default)]
    pub extra: Vec<String>,
    /// Kept at the top of the project list.
    #[serde(default)]
    pub pinned: bool,
}

impl Project {
    /// Every folder of the project, the main one first.
    pub fn roots(&self) -> Vec<String> {
        std::iter::once(self.path.clone()).chain(self.extra.iter().cloned()).collect()
    }
}

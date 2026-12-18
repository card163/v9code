//! Looks for a newer release on GitHub: at start and then every minute.
//!
//! `github.com/<repo>/releases/latest` redirects to `.../releases/tag/vX.Y.Z`; reading that
//! redirect needs no API token and is not subject to the API rate limit.

use std::sync::{Arc, Mutex};
use std::time::Duration;

const REPO: &str = "card163/v9code";
const INTERVAL: Duration = Duration::from_secs(60);

/// A release newer than the running client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub url: String,
}

#[derive(Clone, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Update),
    Failed,
}

pub struct Shared {
    pub available: Arc<Mutex<Option<Update>>>,
    pub status: Arc<Mutex<Status>>,
    wake: std::sync::mpsc::SyncSender<()>,
}

impl Shared {
    pub fn check(&self) {
        let mut status = self.status.lock().unwrap();
        if !matches!(*status, Status::Checking) {
            *status = if self.wake.try_send(()).is_ok() { Status::Checking } else { Status::Failed };
        }
    }
}

/// Parses `v1.2.3` / `1.2.3-rc1` into numbers; anything else is `None`.
fn parse(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse::<u64>().ok()).collect()
}

/// Whether `latest` is a higher version than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse(latest), parse(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// The tag of the latest release, from the redirect of `releases/latest`.
fn latest_tag() -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let resp = agent.get(format!("https://github.com/{REPO}/releases/latest")).call().ok()?;
    let loc = resp.headers().get("location")?.to_str().ok()?;
    let tag = loc.rsplit_once("/tag/")?.1;
    Some(tag.split(['?', '#']).next()?.to_string())
}

fn result(tag: Option<String>) -> Status {
    let Some(tag) = tag.filter(|t| parse(t).is_some()) else {
        return Status::Failed;
    };
    if is_newer(&tag, env!("CARGO_PKG_VERSION")) {
        Status::Available(Update {
            version: tag.trim_start_matches(['v', 'V']).to_string(),
            url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
        })
    } else {
        Status::Current
    }
}

/// Serialize periodic and manual checks on the same worker.
pub fn spawn(repaint: Arc<dyn Fn() + Send + Sync>) -> Shared {
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};
    let (wake, requests) = sync_channel(1);
    let shared = Shared { available: Arc::default(), status: Arc::default(), wake };
    let available = shared.available.clone();
    let status = shared.status.clone();
    std::thread::spawn(move || {
        let mut manual = false;
        loop {
            let outcome = result(latest_tag());
            let mut slot = available.lock().unwrap();
            let found = match &outcome {
                Status::Available(update) => Some(update.clone()),
                Status::Current => None,
                _ => slot.clone(),
            };
            let changed = *slot != found;
            *slot = found;
            drop(slot);
            if manual {
                *status.lock().unwrap() = outcome;
            }
            if manual || changed {
                repaint();
            }
            manual = match requests.recv_timeout(INTERVAL) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => break,
            };
        }
    });
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_results() {
        assert!(matches!(result(None), Status::Failed));
        assert!(matches!(result(Some("bad".into())), Status::Failed));
        assert!(matches!(result(Some(env!("CARGO_PKG_VERSION").into())), Status::Current));
        assert!(matches!(result(Some("v99999.0.0".into())), Status::Available(_)));
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.0.9", "0.0.8"));
        assert!(is_newer("v0.1.0", "0.0.9"));
        assert!(is_newer("v1.0", "0.9.9"));
        assert!(!is_newer("v0.0.8", "0.0.8"));
        assert!(!is_newer("v0.0.7", "0.0.8"));
        assert!(!is_newer("garbage", "0.0.8"));
    }
}

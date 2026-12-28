use std::{ops::Deref, sync::Arc, time::Duration};

use sqlx::MySqlPool;

use crate::{config::Config, hub::Hub, ratelimit::RateLimiter};

pub struct Inner {
    pub cfg: Config,
    pub push_enabled: std::sync::OnceLock<Vec<String>>,
    pub db: MySqlPool,
    pub hub: Hub,
    pub limiter: RateLimiter,
    pub http_github: reqwest::Client,
    pub http_google: reqwest::Client,
    pub http_sms: reqwest::Client,
    /// Writes to object storage and fetches the pictures providers give.
    pub http_files: reqwest::Client,
    /// A valid password hash nobody knows the password of, verified when the email is unknown so
    /// both outcomes of a sign-in take the same time.
    pub dummy_hash: String,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

fn http_client(proxy: Option<&str>) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(8))
        .user_agent("v9-platform");
    if let Some(p) = proxy {
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| format!("bad proxy {p:?}: {e}"))?);
    }
    b.build().map_err(|e| e.to_string())
}

impl AppState {
    pub fn new(cfg: Config, db: MySqlPool) -> Result<AppState, String> {
        let http_github = http_client(cfg.github.as_ref().and_then(|a| a.proxy.as_deref()))?;
        let http_google = http_client(cfg.google.as_ref().and_then(|a| a.proxy.as_deref()))?;
        let dummy_hash = crate::auth::hash_password_sync(&crate::util::random_token("dummy"))?;
        Ok(AppState(Arc::new(Inner { push_enabled: Default::default(), cfg, db, hub: Hub::default(), limiter: RateLimiter::default(), http_github, http_google, http_sms: http_client(None)?, http_files: http_client(None)?, dummy_hash })))
    }
}

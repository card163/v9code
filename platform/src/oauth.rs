//! GitHub and Google sign-in (authorization code flow; Google also with PKCE).

use serde::Deserialize;
use url::Url;

use crate::{config::OAuthApp, state::AppState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    Google,
}

impl Provider {
    pub fn parse(s: &str) -> Option<Provider> {
        match s {
            "github" => Some(Provider::GitHub),
            "google" => Some(Provider::Google),
            _ => None,
        }
    }

    /// The name people know it by.
    pub fn label(self) -> &'static str {
        match self {
            Provider::GitHub => "GitHub",
            Provider::Google => "Google",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::Google => "google",
        }
    }

    pub fn app(self, st: &AppState) -> Option<&OAuthApp> {
        match self {
            Provider::GitHub => st.cfg.github.as_ref(),
            Provider::Google => st.cfg.google.as_ref(),
        }
    }

    fn http(self, st: &AppState) -> &reqwest::Client {
        match self {
            Provider::GitHub => &st.http_github,
            Provider::Google => &st.http_google,
        }
    }
}

pub fn redirect_uri(st: &AppState, p: Provider) -> String {
    format!("{}/auth/{}/callback", st.cfg.public_url, p.name())
}

/// Who the provider says the user is.
#[derive(Clone)]
pub struct Profile {
    pub uid: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub name: Option<String>,
    pub avatar: Option<String>,
}

pub fn authorize_url(st: &AppState, p: Provider, state: &str, code_challenge: &str) -> Option<String> {
    let app = p.app(st)?;
    let redirect = redirect_uri(st, p);
    let mut url = match p {
        Provider::GitHub => Url::parse("https://github.com/login/oauth/authorize").ok()?,
        Provider::Google => Url::parse("https://accounts.google.com/o/oauth2/v2/auth").ok()?,
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &app.client_id);
        q.append_pair("redirect_uri", &redirect);
        q.append_pair("state", state);
        match p {
            Provider::GitHub => {
                q.append_pair("scope", "read:user user:email");
            }
            Provider::Google => {
                q.append_pair("response_type", "code");
                q.append_pair("scope", "openid email profile");
                q.append_pair("code_challenge", code_challenge);
                q.append_pair("code_challenge_method", "S256");
                q.append_pair("prompt", "select_account");
            }
        }
    }
    Some(url.into())
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Trades the code for the user's profile.
pub async fn fetch_profile(st: &AppState, p: Provider, code: &str, verifier: &str) -> Result<Profile, String> {
    let app = p.app(st).ok_or("this provider is not configured")?;
    let http = p.http(st);
    let redirect = redirect_uri(st, p);

    let token_req = match p {
        Provider::GitHub => http.post("https://github.com/login/oauth/access_token").form(&[
            ("client_id", app.client_id.as_str()),
            ("client_secret", app.client_secret.as_str()),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
        ]),
        Provider::Google => http.post("https://oauth2.googleapis.com/token").form(&[
            ("client_id", app.client_id.as_str()),
            ("client_secret", app.client_secret.as_str()),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier),
        ]),
    };
    let reply: TokenReply = send_retry(token_req.header("Accept", "application/json"), p)
        .await?
        .json()
        .await
        .map_err(|e| format!("{} sent an unreadable token reply: {e}", p.name()))?;
    let token = match reply.access_token {
        Some(t) => t,
        None => {
            tracing::warn!("{} refused the code: {:?} {:?}", p.name(), reply.error, reply.error_description);
            return Err(format!("{} refused the sign-in ({})", p.name(), reply.error.unwrap_or_else(|| "no token".into())));
        }
    };

    match p {
        Provider::GitHub => github_profile(http, &token).await,
        Provider::Google => google_profile(http, &token).await,
    }
}

/// The outbound proxy drops a connection now and then; a request that never got
/// through is safe to repeat (the authorization code is only spent once Google answers).
async fn send_retry(req: reqwest::RequestBuilder, p: Provider) -> Result<reqwest::Response, String> {
    let mut last = None;
    for attempt in 0..3u64 {
        let Some(r) = req.try_clone() else { break };
        match r.send().await {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                tracing::warn!("{} request attempt {} failed: {e}", p.name(), attempt + 1);
                last = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(400 * (attempt + 1))).await;
            }
        }
    }
    match last {
        Some(e) => Err(net_error(p, &e)),
        None => Err(format!("{} request failed", p.name())),
    }
}

fn net_error(p: Provider, e: &reqwest::Error) -> String {
    tracing::warn!("{} request failed: {e}", p.name());
    if e.is_timeout() || e.is_connect() {
        format!("the server cannot reach {} (check the outbound proxy)", p.name())
    } else {
        format!("{} request failed", p.name())
    }
}

async fn github_profile(http: &reqwest::Client, token: &str) -> Result<Profile, String> {
    #[derive(Deserialize)]
    struct User {
        id: u64,
        login: String,
        name: Option<String>,
        avatar_url: Option<String>,
    }
    #[derive(Deserialize)]
    struct Email {
        email: String,
        primary: bool,
        verified: bool,
    }
    let get = |url: &str| http.get(url).bearer_auth(token).header("Accept", "application/vnd.github+json");
    let user: User = get("https://api.github.com/user")
        .send()
        .await
        .map_err(|e| net_error(Provider::GitHub, &e))?
        .error_for_status()
        .map_err(|e| format!("github user lookup failed: {e}"))?
        .json()
        .await
        .map_err(|e| format!("github user reply unreadable: {e}"))?;
    // the profile's own email can be unverified or hidden; the email list says which are verified
    let emails: Vec<Email> = match get("https://api.github.com/user/emails").send().await {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
        _ => Vec::new(),
    };
    let pick = emails.iter().find(|e| e.primary && e.verified).or_else(|| emails.iter().find(|e| e.verified));
    Ok(Profile {
        uid: user.id.to_string(),
        email: pick.map(|e| e.email.clone()),
        email_verified: pick.is_some(),
        name: user.name.filter(|n| !n.trim().is_empty()).or(Some(user.login)),
        avatar: user.avatar_url,
    })
}

async fn google_profile(http: &reqwest::Client, token: &str) -> Result<Profile, String> {
    #[derive(Deserialize)]
    struct Info {
        sub: String,
        email: Option<String>,
        #[serde(default)]
        email_verified: bool,
        name: Option<String>,
        picture: Option<String>,
    }
    let info: Info = send_retry(http.get("https://openidconnect.googleapis.com/v1/userinfo").bearer_auth(token), Provider::Google)
        .await?
        .error_for_status()
        .map_err(|e| format!("google user lookup failed: {e}"))?
        .json()
        .await
        .map_err(|e| format!("google user reply unreadable: {e}"))?;
    Ok(Profile { uid: info.sub, email: info.email, email_verified: info.email_verified, name: info.name, avatar: info.picture })
}

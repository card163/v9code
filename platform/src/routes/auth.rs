use std::{net::SocketAddr, time::Duration};

use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use chrono::Duration as ChronoDuration;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    auth::{self, Auth},
    db::{self, DeviceInfo, DeviceOut, UserOut, UserRow},
    error::{ApiError, ApiResult},
    oauth::{self, Profile, Provider},
    state::AppState,
    util::{b64, client_ip, clip, html_escape, iso, normalize_email, now, random_bytes, sha256},
};

/// A browser sign-in must finish within this long.
const OAUTH_TTL: ChronoDuration = ChronoDuration::minutes(10);

#[derive(Serialize)]
pub struct AuthResp {
    pub token: String,
    pub expires_at: String,
    pub user: UserOut,
    pub device: Option<DeviceOut>,
}

/// Binds the device (if given), issues the token.
pub(super) async fn complete_login(st: &AppState, user: &UserRow, device: Option<DeviceInfo>, ip: &str) -> ApiResult<AuthResp> {
    let device_row = match &device {
        Some(info) => Some(db::bind_device(&st.db, user.id, info, ip).await?),
        None => None,
    };
    let (token, expires) = auth::create_session(st, user.id, device_row.as_ref().map(|d| d.id.as_str())).await?;
    let online = device_row.as_ref().map(|d| st.hub.is_online(&d.id)).unwrap_or(false);
    Ok(AuthResp {
        token,
        expires_at: iso(expires),
        user: db::user_out(&st.db, user).await?,
        device: device_row.map(|d| d.out(online)),
    })
}

fn check_password(p: &str) -> ApiResult<()> {
    let n = p.chars().count();
    if !(8..=128).contains(&n) {
        return Err(ApiError::bad("password must be 8 to 128 characters"));
    }
    Ok(())
}

// ------------------------------------------------------------ password

/// Email and password accounts are off unless `V9P_PASSWORD_AUTH=true`: people sign up with GitHub or Google.
fn password_enabled(st: &AppState) -> ApiResult<()> {
    if st.cfg.password_auth {
        Ok(())
    } else {
        Err(ApiError::new(axum::http::StatusCode::FORBIDDEN, "password_disabled", "sign in with GitHub or Google"))
    }
}

#[derive(Deserialize)]
pub struct RegisterReq {
    email: String,
    password: String,
    display_name: Option<String>,
    device: Option<DeviceInfo>,
}

pub async fn register(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterReq>,
) -> ApiResult<Json<AuthResp>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    password_enabled(&st)?;
    if !st.cfg.allow_registration {
        return Err(ApiError::forbidden("registration is closed"));
    }
    if !st.limiter.hit(&format!("register:{ip}"), 10, Duration::from_secs(3600)) {
        return Err(ApiError::too_many());
    }
    let email = normalize_email(&req.email).ok_or_else(|| ApiError::bad("invalid email address"))?;
    check_password(&req.password)?;
    let name = req.display_name.as_deref().map(|n| clip(n, 100)).filter(|n| !n.is_empty()).unwrap_or_else(|| email.split('@').next().unwrap_or("user").to_string());

    let hash = auth::hash_password(req.password).await?;
    let id = match db::insert_user(&st.db, Some(&email), Some(&hash), &name, false, None).await {
        Ok(id) => id,
        Err(e) if db::is_duplicate(&e) => return Err(ApiError::conflict("email_taken", "this email is already registered")),
        Err(e) => return Err(e.into()),
    };
    let user = db::user_by_id(&st.db, id).await?.ok_or_else(ApiError::internal)?;
    Ok(Json(complete_login(&st, &user, req.device, &ip).await?))
}

#[derive(Deserialize)]
pub struct LoginReq {
    email: String,
    password: String,
    device: Option<DeviceInfo>,
}

pub async fn login(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> ApiResult<Json<AuthResp>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    password_enabled(&st)?;
    let email = normalize_email(&req.email).ok_or_else(|| ApiError::bad("invalid email address"))?;
    if !st.limiter.hit(&format!("login-ip:{ip}"), 30, Duration::from_secs(60)) || !st.limiter.hit(&format!("login-mail:{email}"), 10, Duration::from_secs(300)) {
        return Err(ApiError::too_many());
    }
    if req.password.chars().count() > 128 {
        return Err(ApiError::bad("password too long"));
    }
    let user = db::user_by_email(&st.db, &email).await?;
    let hash = user.as_ref().and_then(|u| u.password_hash.clone()).unwrap_or_else(|| st.dummy_hash.clone());
    let ok = auth::verify_password(req.password, hash).await;
    match user {
        Some(u) if ok && u.password_hash.is_some() => Ok(Json(complete_login(&st, &u, req.device, &ip).await?)),
        _ => Err(ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "invalid_credentials", "wrong email or password")),
    }
}

pub async fn logout(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    sqlx::query("DELETE FROM sessions WHERE id = ?").bind(ctx.session_id).execute(&st.db).await?;
    if let Some(d) = &ctx.device_id {
        // signing out cuts the device off the platform now, not at its next reconnect
        st.hub.kick_device(d, "signed-out");
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn providers(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({
        "github": st.cfg.github.is_some(),
        "google": st.cfg.google.is_some(),
        "registration": st.cfg.allow_registration,
        "password": st.cfg.password_auth,
        "phone": st.cfg.phone_enabled(),
        "public_url": st.cfg.public_url,
    }))
}

// -------------------------------------------------------------- OAuth

#[derive(Deserialize)]
pub struct OauthStartReq {
    provider: String,
    /// The sign-in runs in a browser page of this platform, which is sent back to it afterwards.
    #[serde(default)]
    web: bool,
}

pub async fn oauth_start(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<OauthStartReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    if !st.limiter.hit(&format!("oauth-start:{ip}"), 30, Duration::from_secs(600)) {
        return Err(ApiError::too_many());
    }
    start_login(&st, &req.provider, req.web, None).await
}

/// Begins a browser sign-in with a provider; `bind` is the user it is for when this is a signed-in user adding
/// the provider to their account instead of signing in.
pub(super) async fn start_login(st: &AppState, provider: &str, web: bool, bind: Option<u64>) -> ApiResult<Json<serde_json::Value>> {
    let provider = Provider::parse(provider).ok_or_else(|| ApiError::bad("unknown provider"))?;
    if provider.app(st).is_none() {
        return Err(ApiError::new(axum::http::StatusCode::NOT_IMPLEMENTED, "provider_disabled", format!("{} sign-in is not configured on this platform", provider.name())));
    }
    let state = b64(&random_bytes::<32>());
    let login_id = b64(&random_bytes::<32>());
    let verifier = b64(&random_bytes::<32>());
    let challenge = b64(&sha256(&verifier));

    sqlx::query("INSERT INTO oauth_logins (state_hash, login_hash, provider, code_verifier, web, bind_user_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(sha256(&state))
        .bind(sha256(&login_id))
        .bind(provider.name())
        .bind(&verifier)
        .bind(web)
        .bind(bind)
        .bind(now())
        .execute(&st.db)
        .await?;
    let url = oauth::authorize_url(st, provider, &state, &challenge).ok_or_else(ApiError::internal)?;
    Ok(Json(json!({ "login_id": login_id, "url": url, "expires_in": OAUTH_TTL.num_seconds() })))
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn result_page(ok: bool, msg: &str) -> Response {
    result_page_of(if ok { "登录成功" } else { "登录失败" }, ok, msg)
}

fn result_page_of(title: &str, ok: bool, msg: &str) -> Response {
    let color = if ok { "#1a7f37" } else { "#cf222e" };
    let body = format!(
        "<!doctype html><html lang=\"zh\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>V9 Platform</title>\
         <style>body{{font:16px/1.6 -apple-system,Segoe UI,sans-serif;display:grid;place-items:center;height:100vh;margin:0;background:#f6f8fa}}\
         main{{background:#fff;padding:32px 40px;border-radius:12px;box-shadow:0 2px 12px #0001;text-align:center;max-width:420px}}h1{{color:{color};font-size:22px;margin:0 0 8px}}p{{color:#57606a;margin:0}}</style></head>\
         <body><main><h1>{title}</h1><p>{}</p></main></body></html>",
        html_escape(msg)
    );
    let mut r = Html(body).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    r
}

type CallbackRow = (u64, String, String, bool, chrono::NaiveDateTime, Option<u64>);
type PollRow = (u64, String, Option<u64>, Option<String>, chrono::NaiveDateTime);

struct LoginRow {
    id: u64,
    provider: String,
    verifier: String,
    web: bool,
    /// The user this is for, when it adds a provider to an account.
    bind: Option<u64>,
}

pub async fn oauth_callback(State(st): State<AppState>, Path(provider): Path<String>, Query(q): Query<CallbackQuery>) -> Response {
    let Some(p) = Provider::parse(&provider) else {
        return result_page(false, "未知的登录方式");
    };
    let Some(state) = q.state.as_deref().filter(|s| s.len() <= 100) else {
        return result_page(false, "缺少 state 参数,请回到客户端重新发起登录。");
    };
    let row: Result<Option<CallbackRow>, _> =
        sqlx::query_as("SELECT id, provider, code_verifier, web, created_at, bind_user_id FROM oauth_logins WHERE state_hash = ? AND status = 'pending'")
            .bind(sha256(state))
            .fetch_optional(&st.db)
            .await;
    let login = match row {
        Ok(Some((id, provider, verifier, web, created, bind))) if provider == p.name() && created + OAUTH_TTL > now() => LoginRow { id, provider, verifier, web, bind },
        Ok(_) => return result_page(false, "登录链接已失效,请回到客户端重新发起登录。"),
        Err(e) => {
            tracing::error!("oauth callback lookup: {e}");
            return result_page(false, "服务器内部错误,请稍后重试。");
        }
    };
    // claim it, so a replayed callback finds nothing pending
    match sqlx::query("UPDATE oauth_logins SET status = 'working' WHERE id = ? AND status = 'pending'").bind(login.id).execute(&st.db).await {
        Ok(r) if r.rows_affected() == 1 => {}
        _ => return result_page(false, "登录链接已失效,请回到客户端重新发起登录。"),
    }

    let outcome = match (q.error, q.code) {
        (Some(e), _) => Err(format!("{} 拒绝了授权 ({})", login.provider, clip(&e, 60))),
        (None, Some(code)) => finish_oauth(&st, p, &code, &login.verifier, login.bind).await,
        (None, None) => Err("缺少授权码".to_string()),
    };
    match outcome {
        Ok(user_id) => {
            let _ = sqlx::query("UPDATE oauth_logins SET status = 'done', user_id = ? WHERE id = ?").bind(user_id).bind(login.id).execute(&st.db).await;
            match (login.web, login.bind.is_some()) {
                (true, true) => Redirect::to(&format!("{}/?bind=done", st.cfg.public_url)).into_response(),
                (true, false) => Redirect::to(&format!("{}/?oauth=done", st.cfg.public_url)).into_response(),
                (false, true) => result_page_of("绑定成功", true, "已绑定到你的账号,请回到 V9 Code 客户端。可以关闭此页面。"),
                (false, false) => result_page(true, "已完成授权,请回到 V9 Code 客户端继续。可以关闭此页面。"),
            }
        }
        Err(msg) => {
            let _ = sqlx::query("UPDATE oauth_logins SET status = 'error', error = ? WHERE id = ?").bind(clip(&msg, 250)).bind(login.id).execute(&st.db).await;
            match (login.web, login.bind.is_some()) {
                (true, true) => Redirect::to(&format!("{}/?bind=error", st.cfg.public_url)).into_response(),
                (true, false) => Redirect::to(&format!("{}/?oauth=error", st.cfg.public_url)).into_response(),
                (false, true) => result_page_of("绑定失败", false, &msg),
                (false, false) => result_page(false, &msg),
            }
        }
    }
}

async fn finish_oauth(st: &AppState, p: Provider, code: &str, verifier: &str, bind: Option<u64>) -> Result<u64, String> {
    let profile = oauth::fetch_profile(st, p, code, verifier).await?;
    match bind {
        Some(user) => bind_identity(st, p, &profile, user).await,
        None => resolve_user(st, p, profile).await,
    }
}

/// Adds the provider identity to `user`'s account (replacing that provider's earlier one). An identity that belongs
/// to another account is not taken over.
pub async fn bind_identity(st: &AppState, p: Provider, profile: &Profile, user: u64) -> Result<u64, String> {
    let internal = |e: sqlx::Error| {
        tracing::error!("binding an identity: {e}");
        "服务器内部错误,请稍后重试。".to_string()
    };
    match db::identity_user(&st.db, p.name(), &profile.uid).await.map_err(internal)? {
        Some(owner) if owner != user => return Err(format!("这个 {} 账号已经绑定了另一个 V9 账号", p.label())),
        Some(_) => return Ok(user),
        None => {}
    }
    sqlx::query("DELETE FROM oauth_identities WHERE user_id = ? AND provider = ?").bind(user).bind(p.name()).execute(&st.db).await.map_err(internal)?;
    match db::insert_identity(&st.db, user, p.name(), &profile.uid, profile.email.as_deref()).await {
        Ok(()) => Ok(user),
        Err(e) if db::is_duplicate(&e) => Err(format!("这个 {} 账号已经绑定了另一个 V9 账号", p.label())),
        Err(e) => Err(internal(e)),
    }
}

/// Finds or creates the account for a provider identity.
pub async fn resolve_user(st: &AppState, p: Provider, profile: Profile) -> Result<u64, String> {
    let internal = |e: sqlx::Error| {
        tracing::error!("oauth user resolution: {e}");
        "服务器内部错误,请稍后重试。".to_string()
    };
    if let Some(uid) = db::identity_user(&st.db, p.name(), &profile.uid).await.map_err(internal)? {
        return Ok(uid);
    }
    let email = profile.email.as_deref().filter(|_| profile.email_verified).and_then(normalize_email);

    if let Some(email) = &email {
        if let Some(existing) = db::user_by_email(&st.db, email).await.map_err(internal)? {
            if !existing.email_verified {
                // Somebody registered this address with a password without proving they own it, and
                // now the real owner shows up. Drop that password and its sign-ins before linking.
                sqlx::query("UPDATE users SET password_hash = NULL, email_verified = 1 WHERE id = ?").bind(existing.id).execute(&st.db).await.map_err(internal)?;
                sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(existing.id).execute(&st.db).await.map_err(internal)?;
            }
            link(st, p, existing.id, &profile).await?;
            return Ok(existing.id);
        }
    }
    if !st.cfg.allow_registration {
        return Err("注册已关闭".into());
    }
    let name = profile
        .name
        .as_deref()
        .map(|n| clip(n, 100))
        .filter(|n| !n.is_empty())
        .or_else(|| email.as_ref().and_then(|e| e.split('@').next().map(String::from)))
        .unwrap_or_else(|| "user".into());
    let id = match db::insert_user(&st.db, email.as_deref(), None, &name, email.is_some(), profile.avatar.as_deref().map(|a| clip(a, 500)).as_deref()).await {
        Ok(id) => id,
        Err(e) if db::is_duplicate(&e) => {
            // the same person finished two sign-ins at once; take what the first created
            return db::identity_user(&st.db, p.name(), &profile.uid).await.map_err(internal)?.ok_or_else(|| "请重试".to_string());
        }
        Err(e) => return Err(internal(e)),
    };
    link(st, p, id, &profile).await?;
    // the picture the account came with is kept (and copied to our storage), to be put back later
    if let Some(picture) = profile.avatar.as_deref().map(|a| clip(a, 500)).filter(|a| a.starts_with("https://")) {
        let _ = sqlx::query("UPDATE users SET avatar_original = ? WHERE id = ?").bind(&picture).bind(id).execute(&st.db).await;
        tokio::spawn(super::profile::archive_original(st.clone(), id, picture));
    }
    Ok(id)
}

async fn link(st: &AppState, p: Provider, user_id: u64, profile: &Profile) -> Result<(), String> {
    match db::insert_identity(&st.db, user_id, p.name(), &profile.uid, profile.email.as_deref()).await {
        Ok(()) => Ok(()),
        Err(e) if db::is_duplicate(&e) => Ok(()),
        Err(e) => {
            tracing::error!("linking identity: {e}");
            Err("服务器内部错误,请稍后重试。".into())
        }
    }
}

#[derive(Deserialize)]
pub struct PollReq {
    login_id: String,
    device: Option<DeviceInfo>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum PollResp {
    Pending,
    Error { message: String },
    Ok(Box<AuthResp>),
}

/// The client asks until the browser sign-in is done; the answer carries the token, once.
pub async fn oauth_poll(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PollReq>,
) -> ApiResult<Json<PollResp>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    if !st.limiter.hit(&format!("oauth-poll:{ip}"), 240, Duration::from_secs(60)) {
        return Err(ApiError::too_many());
    }
    if req.login_id.len() > 100 {
        return Err(ApiError::bad("bad login_id"));
    }
    let row: Option<PollRow> =
        sqlx::query_as("SELECT id, status, user_id, error, created_at FROM oauth_logins WHERE login_hash = ? AND bind_user_id IS NULL").bind(sha256(&req.login_id)).fetch_optional(&st.db).await?;
    let Some((id, status, user_id, error, created)) = row else {
        return Err(ApiError::not_found("this sign-in does not exist or was already collected"));
    };
    if created + OAUTH_TTL * 2 < now() {
        sqlx::query("DELETE FROM oauth_logins WHERE id = ?").bind(id).execute(&st.db).await?;
        return Ok(Json(PollResp::Error { message: "sign-in expired".into() }));
    }
    match status.as_str() {
        "done" => {
            // one winner collects it
            let r = sqlx::query("DELETE FROM oauth_logins WHERE id = ? AND status = 'done'").bind(id).execute(&st.db).await?;
            if r.rows_affected() != 1 {
                return Ok(Json(PollResp::Pending));
            }
            let user = db::user_by_id(&st.db, user_id.ok_or_else(ApiError::internal)?).await?.ok_or_else(ApiError::internal)?;
            Ok(Json(PollResp::Ok(Box::new(complete_login(&st, &user, req.device, &ip).await?))))
        }
        "error" => {
            sqlx::query("DELETE FROM oauth_logins WHERE id = ?").bind(id).execute(&st.db).await?;
            Ok(Json(PollResp::Error { message: error.unwrap_or_else(|| "sign-in failed".into()) }))
        }
        _ => Ok(Json(PollResp::Pending)),
    }
}

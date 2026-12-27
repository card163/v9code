use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{extract::FromRequestParts, http::request::Parts};
use chrono::Duration;

use crate::{
    db,
    error::{ApiError, ApiResult},
    state::AppState,
    util::{now, random_token, sha256},
};

pub const TOKEN_PREFIX: &str = "v9p_";

pub fn hash_password_sync(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(password.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
}

pub async fn hash_password(password: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || hash_password_sync(&password))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| {
            tracing::error!("password hashing failed: {e}");
            ApiError::internal()
        })
}

pub async fn verify_password(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || match PasswordHash::new(&hash) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    })
    .await
    .unwrap_or(false)
}

/// Who a token belongs to.
#[derive(Clone, Debug)]
pub struct AuthCtx {
    pub session_id: u64,
    pub user_id: u64,
    /// The device the token was issued to, if any.
    pub device_id: Option<String>,
    /// `user` or `admin`.
    pub role: String,
}

impl AuthCtx {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }
}

/// Issues a token for the user (and device). Only its SHA-256 is stored.
pub async fn create_session(st: &AppState, user_id: u64, device_id: Option<&str>) -> ApiResult<(String, chrono::NaiveDateTime)> {
    let user = db::user_by_id(&st.db, user_id).await?.ok_or_else(ApiError::unauthorized)?;
    if user.disabled {
        return Err(ApiError::forbidden("this account is disabled"));
    }
    // accounts named in V9P_ADMINS become administrators the first time they sign in
    if user.role != "admin" && user.email.as_deref().is_some_and(|e| user.email_verified && st.cfg.admins.contains(&e.to_lowercase())) {
        sqlx::query("UPDATE users SET role = 'admin' WHERE id = ?").bind(user_id).execute(&st.db).await?;
    }
    let token = random_token(TOKEN_PREFIX);
    let expires = now() + Duration::days(st.cfg.session_days);
    db::insert_session(&st.db, &sha256(&token), user_id, device_id, expires).await?;
    Ok((token, expires))
}

pub async fn authenticate(st: &AppState, token: &str) -> ApiResult<AuthCtx> {
    if !token.starts_with(TOKEN_PREFIX) || token.len() > 100 {
        return Err(ApiError::unauthorized());
    }
    let row = db::session_by_hash(&st.db, &sha256(token)).await?.ok_or_else(ApiError::unauthorized)?;
    if row.expires_at <= now() || row.disabled {
        return Err(ApiError::unauthorized());
    }
    Ok(AuthCtx { session_id: row.id, user_id: row.user_id, device_id: row.device_id, role: row.role })
}

fn bearer(parts: &Parts) -> Option<String> {
    let v = parts.headers.get("authorization")?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim().to_string())
}

fn query_token(parts: &Parts) -> Option<String> {
    let q = parts.uri.query()?;
    url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "token").map(|(_, v)| v.into_owned())
}

/// `Authorization: Bearer <token>`.
pub struct Auth(pub AuthCtx);

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, ApiError> {
        let token = bearer(parts).ok_or_else(ApiError::unauthorized)?;
        Ok(Auth(authenticate(st, &token).await?))
    }
}

/// For WebSocket routes: the header, or `?token=` for clients that cannot set headers.
pub struct WsAuth(pub AuthCtx);

impl FromRequestParts<AppState> for WsAuth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, ApiError> {
        let token = bearer(parts).or_else(|| query_token(parts)).ok_or_else(ApiError::unauthorized)?;
        Ok(WsAuth(authenticate(st, &token).await?))
    }
}

/// A signed-in administrator; anyone else is refused with 403.
pub struct Admin(pub AuthCtx);

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, ApiError> {
        let Auth(ctx) = Auth::from_request_parts(parts, st).await?;
        if !ctx.is_admin() {
            return Err(ApiError::forbidden("administrators only"));
        }
        Ok(Admin(ctx))
    }
}

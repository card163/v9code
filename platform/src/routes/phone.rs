//! Signing in with a phone number: a code is sent by SMS, and entering it signs in (making the account the
//! first time).

use std::{net::SocketAddr, time::Duration};

use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::Duration as Span;
use serde::Deserialize;
use serde_json::json;

use super::auth::{complete_login, AuthResp};
use crate::auth::Auth;
use crate::{
    db::{self, DeviceInfo},
    error::{ApiError, ApiResult},
    sms,
    state::AppState,
    util::{client_ip, now, random_bytes, sha256},
};

/// How long a code works.
const CODE_TTL: Span = Span::minutes(5);
/// Between two codes for one number.
const COOLDOWN: Span = Span::seconds(60);
/// Codes for one number in 24 hours.
const PER_DAY: i64 = 50;
/// Wrong tries before the code is dead.
const MAX_ATTEMPTS: u8 = 5;

/// Six digits, every one as likely as any other.
fn new_code() -> String {
    loop {
        let n = u32::from_le_bytes(random_bytes::<4>());
        // 4,294,000,000 is a multiple of a million: no digit is favoured
        if n < 4_294_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

fn code_hash(phone: &str, code: &str) -> Vec<u8> {
    sha256(&format!("{phone}:{code}"))
}

fn enabled(st: &AppState) -> ApiResult<()> {
    if st.cfg.phone_enabled() {
        Ok(())
    } else {
        Err(disabled())
    }
}

fn disabled() -> ApiError {
    ApiError::new(StatusCode::NOT_IMPLEMENTED, "phone_disabled", "sign-in with a phone number is not set up on this platform")
}

#[derive(Deserialize)]
pub struct SendReq {
    phone: String,
}

/// Sends a code to `phone`, within the limits: per address, per number (a minute apart, fifty a day).
async fn issue(st: &AppState, ip: &str, phone: &str) -> ApiResult<Json<serde_json::Value>> {
    // a test number has its own code and is sent nothing; any other number needs the SMS service
    let test_code = st.cfg.test_code.clone().filter(|_| st.cfg.test_numbers.iter().any(|n| n == phone));
    let sms_cfg = match test_code {
        Some(_) => None,
        None => Some(st.cfg.sms.clone().ok_or_else(disabled)?),
    };
    if !st.limiter.hit(&format!("sms-ip:{ip}"), 20, Duration::from_secs(3600)) {
        return Err(ApiError::too_many());
    }
    let latest: Option<(chrono::NaiveDateTime,)> = sqlx::query_as("SELECT created_at FROM phone_codes WHERE phone = ? ORDER BY created_at DESC LIMIT 1").bind(phone).fetch_optional(&st.db).await?;
    if let Some((at,)) = latest {
        let wait = (at + COOLDOWN - now()).num_seconds();
        if wait > 0 {
            return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_soon", format!("a code was just sent; try again in {wait} seconds")));
        }
    }
    let (today,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM phone_codes WHERE phone = ? AND created_at > ?").bind(phone).bind(now() - Span::hours(24)).fetch_one(&st.db).await?;
    if today >= PER_DAY {
        return Err(ApiError::too_many());
    }

    let code = test_code.unwrap_or_else(new_code);
    // an older code is no good once a newer one is out
    sqlx::query("UPDATE phone_codes SET used = 1 WHERE phone = ? AND used = 0").bind(phone).execute(&st.db).await?;
    let id = sqlx::query("INSERT INTO phone_codes (phone, code_hash, created_at, expires_at) VALUES (?, ?, ?, ?)")
        .bind(phone)
        .bind(code_hash(phone, &code))
        .bind(now())
        .bind(now() + CODE_TTL)
        .execute(&st.db)
        .await?
        .last_insert_id();
    let sent = match &sms_cfg {
        Some(cfg) => sms::send_code(cfg, &st.http_sms, st.cfg.sms_endpoint.as_deref(), phone, &code).await,
        None => Ok(()),
    };
    if let Err(e) = sent {
        tracing::error!("sending a code to {} failed: {e}", sms::mask_phone(phone));
        sqlx::query("DELETE FROM phone_codes WHERE id = ?").bind(id).execute(&st.db).await?;
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, "sms_failed", "the code could not be sent; try again later"));
    }
    Ok(Json(json!({ "ok": true, "cooldown": COOLDOWN.num_seconds(), "expires_in": CODE_TTL.num_seconds() })))
}

/// Takes the code for `phone` if it is the right one: used up, so it works once.
async fn check(st: &AppState, ip: &str, phone: &str, code: &str) -> ApiResult<()> {
    if !st.limiter.hit(&format!("sms-verify-ip:{ip}"), 30, Duration::from_secs(600)) || !st.limiter.hit(&format!("sms-verify:{phone}"), 15, Duration::from_secs(600)) {
        return Err(ApiError::too_many());
    }
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(wrong_code());
    }
    let row: Option<(u64, Vec<u8>, u8)> = sqlx::query_as("SELECT id, code_hash, attempts FROM phone_codes WHERE phone = ? AND used = 0 AND expires_at > ? ORDER BY created_at DESC LIMIT 1")
        .bind(phone)
        .bind(now())
        .fetch_optional(&st.db)
        .await?;
    let Some((id, hash, attempts)) = row else { return Err(wrong_code()) };
    if hash != code_hash(phone, code) {
        // the code dies with its last try
        let dead = attempts + 1 >= MAX_ATTEMPTS;
        sqlx::query("UPDATE phone_codes SET attempts = attempts + 1, used = ? WHERE id = ?").bind(dead).bind(id).execute(&st.db).await?;
        return Err(wrong_code());
    }
    // one winner uses it
    let taken = sqlx::query("UPDATE phone_codes SET used = 1 WHERE id = ? AND used = 0").bind(id).execute(&st.db).await?;
    if taken.rows_affected() != 1 {
        return Err(wrong_code());
    }
    Ok(())
}

fn number(input: &str) -> ApiResult<String> {
    sms::normalize_phone(input).ok_or_else(|| ApiError::bad("invalid phone number (a mainland mobile number is needed)"))
}

/// Sign-in: a code for a number that has an account, or may get one.
pub async fn send(State(st): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(req): Json<SendReq>) -> ApiResult<Json<serde_json::Value>> {
    enabled(&st)?;
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    let phone = number(&req.phone)?;
    if !st.cfg.allow_registration && db::identity_user(&st.db, "phone", &phone).await?.is_none() {
        return Err(ApiError::forbidden("registration is closed"));
    }
    issue(&st, &ip, &phone).await
}

#[derive(Deserialize)]
pub struct VerifyReq {
    phone: String,
    code: String,
    device: Option<DeviceInfo>,
}

fn wrong_code() -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "code_invalid", "the code is wrong or has expired")
}

pub async fn verify(State(st): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(req): Json<VerifyReq>) -> ApiResult<Json<AuthResp>> {
    enabled(&st)?;
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    let phone = number(&req.phone)?;
    check(&st, &ip, &phone, &req.code).await?;

    let user_id = match db::identity_user(&st.db, "phone", &phone).await? {
        Some(id) => id,
        None => {
            if !st.cfg.allow_registration {
                return Err(ApiError::forbidden("registration is closed"));
            }
            let name = format!("用户{}", &phone[phone.len() - 4..]);
            match db::insert_user(&st.db, None, None, &name, false, None).await {
                Ok(id) => {
                    match db::insert_identity(&st.db, id, "phone", &phone, None).await {
                        Ok(()) => id,
                        // the same number finished two sign-ins at once: the other one made the account
                        Err(e) if db::is_duplicate(&e) => {
                            sqlx::query("DELETE FROM users WHERE id = ?").bind(id).execute(&st.db).await?;
                            db::identity_user(&st.db, "phone", &phone).await?.ok_or_else(ApiError::internal)?
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
    };
    let user = db::user_by_id(&st.db, user_id).await?.ok_or_else(ApiError::internal)?;
    Ok(Json(complete_login(&st, &user, req.device, &ip).await?))
}

// ------------------------------------------------------- of a signed-in account

fn taken() -> ApiError {
    ApiError::conflict("phone_taken", "this phone number belongs to another account")
}

/// A code for a number the signed-in account wants to bind (or to change to).
pub async fn bind_send(State(st): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Auth(ctx): Auth, Json(req): Json<SendReq>) -> ApiResult<Json<serde_json::Value>> {
    enabled(&st)?;
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    let phone = number(&req.phone)?;
    // no message is spent on a number that cannot be bound
    if db::identity_user(&st.db, "phone", &phone).await?.is_some_and(|owner| owner != ctx.user_id) {
        return Err(taken());
    }
    issue(&st, &ip, &phone).await
}

#[derive(Deserialize)]
pub struct BindReq {
    phone: String,
    code: String,
}

/// Binds the number to the account, replacing the one it had.
pub async fn bind_verify(State(st): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Auth(ctx): Auth, Json(req): Json<BindReq>) -> ApiResult<Json<serde_json::Value>> {
    enabled(&st)?;
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    let phone = number(&req.phone)?;
    check(&st, &ip, &phone, &req.code).await?;
    match db::identity_user(&st.db, "phone", &phone).await? {
        Some(owner) if owner != ctx.user_id => return Err(taken()),
        Some(_) => {} // already this account's
        None => {
            sqlx::query("DELETE FROM oauth_identities WHERE user_id = ? AND provider = 'phone'").bind(ctx.user_id).execute(&st.db).await?;
            match db::insert_identity(&st.db, ctx.user_id, "phone", &phone, None).await {
                Ok(()) => {}
                Err(e) if db::is_duplicate(&e) => return Err(taken()),
                Err(e) => return Err(e.into()),
            }
        }
    }
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    Ok(Json(json!({ "user": db::user_out(&st.db, &user).await? })))
}

/// Takes the number off the account, unless it is the only way the account can be signed in to.
pub async fn unbind(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    let (others,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM oauth_identities WHERE user_id = ? AND provider <> 'phone'").bind(ctx.user_id).fetch_one(&st.db).await?;
    if others == 0 && user.password_hash.is_none() {
        return Err(ApiError::conflict("last_login_method", "this is the only way to sign in to the account"));
    }
    sqlx::query("DELETE FROM oauth_identities WHERE user_id = ? AND provider = 'phone'").bind(ctx.user_id).execute(&st.db).await?;
    Ok(Json(json!({ "user": db::user_out(&st.db, &user).await? })))
}

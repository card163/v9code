//! The sign-in methods of a signed-in account: adding GitHub or Google (the same browser round trip as signing
//! in, but for this account), and removing them.

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use super::auth::start_login;
use crate::{
    auth::Auth,
    db,
    error::{ApiError, ApiResult},
    oauth::Provider,
    state::AppState,
    util::{now, sha256},
};

#[derive(Deserialize)]
pub struct StartReq {
    /// The page that starts it is this platform's own, which is sent back to it afterwards.
    #[serde(default)]
    web: bool,
}

pub async fn start(State(st): State<AppState>, Auth(ctx): Auth, Path(provider): Path<String>, Json(req): Json<StartReq>) -> ApiResult<Json<serde_json::Value>> {
    if !st.limiter.hit(&format!("bind-start:{}", ctx.user_id), 20, std::time::Duration::from_secs(600)) {
        return Err(ApiError::too_many());
    }
    start_login(&st, &provider, req.web, Some(ctx.user_id)).await
}

#[derive(Deserialize)]
pub struct PollReq {
    login_id: String,
}

/// Whether the browser round trip is done: `pending`, `error`, or `ok` with the account as it is now.
pub async fn poll(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<PollReq>) -> ApiResult<Json<serde_json::Value>> {
    if req.login_id.len() > 100 {
        return Err(ApiError::bad("bad login_id"));
    }
    let row: Option<(u64, String, Option<String>, chrono::NaiveDateTime)> =
        sqlx::query_as("SELECT id, status, error, created_at FROM oauth_logins WHERE login_hash = ? AND bind_user_id = ?").bind(sha256(&req.login_id)).bind(ctx.user_id).fetch_optional(&st.db).await?;
    let Some((id, status, error, created)) = row else { return Err(ApiError::not_found("no such attempt")) };
    if created + chrono::Duration::minutes(20) < now() {
        sqlx::query("DELETE FROM oauth_logins WHERE id = ?").bind(id).execute(&st.db).await?;
        return Ok(Json(json!({ "status": "error", "message": "expired" })));
    }
    match status.as_str() {
        "done" => {
            sqlx::query("DELETE FROM oauth_logins WHERE id = ?").bind(id).execute(&st.db).await?;
            let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
            Ok(Json(json!({ "status": "ok", "user": db::user_out(&st.db, &user).await? })))
        }
        "error" => {
            sqlx::query("DELETE FROM oauth_logins WHERE id = ?").bind(id).execute(&st.db).await?;
            Ok(Json(json!({ "status": "error", "message": error.unwrap_or_else(|| "binding failed".into()) })))
        }
        _ => Ok(Json(json!({ "status": "pending" }))),
    }
}

/// Removes a provider from the account, unless it is the only way the account can be signed in to.
pub async fn unbind(State(st): State<AppState>, Auth(ctx): Auth, Path(provider): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let provider = Provider::parse(&provider).ok_or_else(|| ApiError::bad("unknown provider"))?;
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    let (others,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM oauth_identities WHERE user_id = ? AND provider <> ?").bind(ctx.user_id).bind(provider.name()).fetch_one(&st.db).await?;
    if others == 0 && user.password_hash.is_none() {
        return Err(ApiError::conflict("last_login_method", "this is the only way to sign in to the account"));
    }
    sqlx::query("DELETE FROM oauth_identities WHERE user_id = ? AND provider = ?").bind(ctx.user_id).bind(provider.name()).execute(&st.db).await?;
    Ok(Json(json!({ "user": db::user_out(&st.db, &user).await? })))
}

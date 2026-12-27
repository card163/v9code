use crate::{
    auth::Auth,
    db::{self, DeviceInfo},
    error::{ApiError, ApiResult},
    state::AppState,
    util::{client_ip, now, random_token, sha256},
};
use axum::{
    extract::{ConnectInfo, State},
    http::HeaderMap,
    Json,
};
use serde_json::{json, Value};
use std::net::SocketAddr;

pub async fn issue(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let host = ctx.device_id.ok_or_else(ApiError::unauthorized)?;
    let device = db::device_by_id(&st.db, ctx.user_id, &host)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    if device.kind != "client" {
        return Err(ApiError::unauthorized());
    }
    let ticket = random_token("v9pair_");
    let expires = now() + chrono::Duration::seconds(90);
    sqlx::query("INSERT INTO mobile_pairs(session_id,digest,expires_at) VALUES(?,?,?) ON DUPLICATE KEY UPDATE digest=VALUES(digest),expires_at=VALUES(expires_at),claim=NULL,code=NULL,approved=FALSE").bind(ctx.session_id).bind(sha256(&ticket)).bind(expires).execute(&st.db).await?;
    Ok(Json(json!({"ticket":ticket})))
}

#[derive(serde::Deserialize)]
pub struct Redeem {
    claim: String,
    device: DeviceInfo,
}
pub async fn redeem(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(mut req): Json<Redeem>,
) -> ApiResult<Json<Value>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    if !st.limiter.hit(
        &format!("pair-poll:{ip}"),
        300,
        std::time::Duration::from_secs(60),
    ) {
        return Err(ApiError::too_many());
    }
    let mut tx = st.db.begin().await?;
    let (uid,host,approved):(u64,String,bool)=sqlx::query_as("SELECT s.user_id,s.device_id,p.approved FROM mobile_pairs p JOIN sessions s ON s.id=p.session_id WHERE p.claim=? AND p.expires_at>? AND s.expires_at>? FOR UPDATE").bind(sha256(&req.claim)).bind(now()).bind(now()).fetch_optional(&mut *tx).await?.ok_or_else(ApiError::unauthorized)?;
    if !approved {
        return Ok(Json(json!({"pending":true})));
    }
    if !req
        .device
        .public_key
        .as_deref()
        .is_some_and(db::valid_public_key)
    {
        return Err(ApiError::bad("无效的手机密钥"));
    }
    sqlx::query("DELETE FROM mobile_pairs WHERE claim=?")
        .bind(sha256(&req.claim))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    req.device.kind = Some("web".into());
    let user = db::user_by_id(&st.db, uid)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let login = super::auth::complete_login(&st, &user, Some(req.device), &ip).await?;
    let mut out = json!(login);
    out["host"] = json!(host);
    Ok(Json(out))
}

#[derive(serde::Deserialize)]
pub struct Ticket {
    ticket: String,
    action: Option<String>,
}
pub async fn scan(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<Ticket>,
) -> ApiResult<Json<Value>> {
    let ip = client_ip(&headers, peer, st.cfg.trust_proxy);
    if !st.limiter.hit(
        &format!("pair-scan:{ip}"),
        30,
        std::time::Duration::from_secs(60),
    ) {
        return Err(ApiError::too_many());
    }
    let claim = random_token("claim_");
    let code = format!(
        "{:06}",
        u32::from_le_bytes(crate::util::random_bytes()) % 1_000_000
    );
    let updated = sqlx::query(
        "UPDATE mobile_pairs SET claim=?,code=? WHERE digest=? AND claim IS NULL AND expires_at>?",
    )
    .bind(sha256(&claim))
    .bind(&code)
    .bind(sha256(&req.ticket))
    .bind(now())
    .execute(&st.db)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::bad("二维码已失效或已被扫描，请在电脑刷新"));
    }
    Ok(Json(json!({"claim":claim,"code":code})))
}
pub async fn decision(
    State(st): State<AppState>,
    Auth(ctx): Auth,
    Json(req): Json<Ticket>,
) -> ApiResult<Json<Value>> {
    let hash = sha256(&req.ticket);
    match req.action.as_deref() {
        Some("cancel") => {
            sqlx::query("DELETE FROM mobile_pairs WHERE session_id=? AND digest=?")
                .bind(ctx.session_id)
                .bind(hash)
                .execute(&st.db)
                .await?;
            Ok(Json(json!({"cancelled":true})))
        }
        Some("approve") => {
            let done=sqlx::query("UPDATE mobile_pairs SET approved=TRUE WHERE session_id=? AND digest=? AND claim IS NOT NULL AND expires_at>?").bind(ctx.session_id).bind(hash).bind(now()).execute(&st.db).await?;
            if done.rows_affected() != 1 {
                return Err(ApiError::bad("配对已失效"));
            }
            Ok(Json(json!({"approved":true})))
        }
        Some("status") => {
            let row:Option<(Option<String>,bool)>=sqlx::query_as("SELECT code,approved FROM mobile_pairs WHERE session_id=? AND digest=? AND expires_at>?").bind(ctx.session_id).bind(hash).bind(now()).fetch_optional(&st.db).await?;
            let Some((code, approved)) = row else {
                return Ok(Json(json!({"ended":true})));
            };
            Ok(Json(json!({"code":code,"approved":approved})))
        }
        _ => Err(ApiError::bad("无效操作")),
    }
}

#[derive(serde::Deserialize)]
pub struct Cancel {
    claim: String,
}
pub async fn cancel(State(st): State<AppState>, Json(req): Json<Cancel>) -> ApiResult<Json<Value>> {
    sqlx::query("DELETE FROM mobile_pairs WHERE claim=?")
        .bind(sha256(&req.claim))
        .execute(&st.db)
        .await?;
    Ok(Json(json!({"cancelled":true})))
}

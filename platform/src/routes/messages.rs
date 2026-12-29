//! Team chat: discovery and rendezvous for direct links, and a mailbox for a device that is offline. The mailbox
//! holds only what the sender's device sealed for the receiver's key: the platform cannot read or change it.
use crate::{
    auth::Auth,
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{extract::State, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddrV4;

async fn peers(
    st: &AppState,
    me: u64,
) -> ApiResult<Vec<(u64, String, Option<String>, Option<String>, bool)>> {
    Ok(sqlx::query_as(
        "SELECT DISTINCT u.id,u.display_name,u.avatar_url,u.email,u.email_verified FROM team_members a
         JOIN team_members b ON a.team_id=b.team_id JOIN users u ON u.id=b.user_id
         WHERE a.user_id=? AND a.approved AND b.approved AND b.user_id<>? AND NOT u.disabled
         ORDER BY u.display_name,u.id"
    ).bind(me).bind(me).fetch_all(&st.db).await?)
}

pub async fn directory(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let me = ctx.user_id;
    let device = ctx
        .device_id
        .as_deref()
        .ok_or_else(ApiError::unauthorized)?;
    let contacts: Vec<_> = peers(&st, me)
        .await?
        .into_iter()
        .map(|(id, name, url, email, verified)| {
            let picture = crate::db::account_picture(url, email.as_deref(), verified);
            json!({"id":id,"name":name,"picture":picture})
        })
        .collect();
    let devices = sqlx::query_as::<_, (u64, String, String)>(
        "SELECT d.user_id,d.id,d.public_key FROM devices d JOIN users u ON u.id=d.user_id
         WHERE d.id<>? AND d.public_key IS NOT NULL AND NOT u.disabled AND (d.user_id=? OR EXISTS
         (SELECT 1 FROM team_members a JOIN team_members b ON b.team_id=a.team_id
          WHERE a.user_id=? AND b.user_id=d.user_id AND a.approved AND b.approved))",
    )
    .bind(device)
    .bind(me)
    .bind(me)
    .fetch_all(&st.db)
    .await?;
    // Losing the signaling socket does not revoke an already authenticated direct link.
    let (devices, offline): (Vec<_>, Vec<_>) = devices
        .into_iter()
        .partition(|(_, id, _)| st.hub.is_online(id));
    Ok(Json(
        json!({"me":me,"contacts":contacts,"devices":devices,"offline":offline}),
    ))
}

pub async fn online(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let device = ctx
        .device_id
        .as_deref()
        .ok_or_else(ApiError::unauthorized)?;
    let event = json!({"type":"dm.sync"});
    st.hub.broadcast_user(ctx.user_id, Some(device), &event);
    for (user, ..) in peers(&st, ctx.user_id).await? {
        st.hub.broadcast_user(user, None, &event);
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    to: String,
    call: String,
    answer: bool,
    addrs: Vec<SocketAddrV4>,
    fp: String,
    token: String,
}
pub async fn signal(
    State(st): State<AppState>,
    Auth(ctx): Auth,
    Json(req): Json<Signal>,
) -> ApiResult<Json<Value>> {
    let from = ctx
        .device_id
        .as_deref()
        .ok_or_else(ApiError::unauthorized)?;
    let hex = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let call = uuid::Uuid::parse_str(&req.call).map_err(|_| ApiError::bad("无效的连接标识"))?;
    if from == req.to
        || !hex(&req.fp)
        || (if req.answer {
            !req.token.is_empty()
        } else {
            !hex(&req.token)
        })
        || req.addrs.is_empty()
        || req.addrs.len() > 16
        || req.addrs.iter().any(|a| {
            let ip = a.ip();
            a.port() == 0
                || ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_link_local()
        })
    {
        return Err(ApiError::bad("无效的直连参数"));
    }
    let target: Option<u64> = sqlx::query_scalar(
        "SELECT d.user_id FROM devices d JOIN users u ON u.id=d.user_id
         WHERE d.id=? AND d.public_key IS NOT NULL AND NOT u.disabled AND (d.user_id=? OR EXISTS
         (SELECT 1 FROM team_members a JOIN team_members b ON b.team_id=a.team_id
          WHERE a.user_id=? AND b.user_id=d.user_id AND a.approved AND b.approved))",
    )
    .bind(&req.to)
    .bind(ctx.user_id)
    .bind(ctx.user_id)
    .fetch_optional(&st.db)
    .await?;
    let target = target.ok_or_else(|| ApiError::forbidden("仅限同账号或已审核的同团队成员"))?;
    let event = json!({"type":"dm.signal","from":from,"call":call.to_string(),"answer":req.answer,
        "offer":{"addrs":req.addrs,"fp":req.fp,"token":req.token}});
    if !st.hub.send_to(&req.to, target, &event) {
        return Err(ApiError::not_found("对方设备离线"));
    }
    Ok(Json(json!({})))
}

/// The most a sealed message may be (the app sends at most 16 MB of files, in base64, sealed).
const MAIL_MAX: usize = 24 * 1024 * 1024;
/// What one device may have waiting: messages and bytes.
const MAIL_COUNT: i64 = 2000;
const MAIL_BYTES: i64 = 256 * 1024 * 1024;
const MAIL_DAYS: u64 = 30;
/// A call of `GET /api/dm/mailbox` hands over at most this many items, and about this many bytes.
const MAIL_PAGE_ITEMS: i64 = 50;
const MAIL_PAGE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
pub struct MailPut {
    /// The device it is for.
    to: String,
    /// What makes the same message the same (so that sending it twice leaves one).
    key: String,
    /// The sealed message, in base64.
    blob: String,
}

pub async fn mailbox_put(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<MailPut>) -> ApiResult<Json<Value>> {
    let from = ctx.device_id.as_deref().ok_or_else(ApiError::unauthorized)?;
    if from == req.to || req.key.is_empty() || req.key.len() > 100 || !req.key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(ApiError::bad("无效的消息标识"));
    }
    let blob = STANDARD.decode(req.blob.trim()).ok().filter(|b| !b.is_empty() && b.len() <= MAIL_MAX).ok_or_else(|| ApiError::bad("消息为空或太大"))?;
    // only to a device of the same account or of an approved team mate, as for a direct link
    let target: Option<u64> = sqlx::query_scalar(
        "SELECT d.user_id FROM devices d JOIN users u ON u.id=d.user_id
         WHERE d.id=? AND d.public_key IS NOT NULL AND NOT u.disabled AND (d.user_id=? OR EXISTS
         (SELECT 1 FROM team_members a JOIN team_members b ON b.team_id=a.team_id
          WHERE a.user_id=? AND b.user_id=d.user_id AND a.approved AND b.approved))",
    )
    .bind(&req.to)
    .bind(ctx.user_id)
    .bind(ctx.user_id)
    .fetch_optional(&st.db)
    .await?;
    let target = target.ok_or_else(|| ApiError::forbidden("仅限同账号或已审核的同团队成员"))?;
    let now = now_secs();
    // what has waited too long is dropped
    sqlx::query("DELETE FROM dm_mailbox WHERE created_at < ? LIMIT 200").bind(now.saturating_sub(MAIL_DAYS * 86_400)).execute(&st.db).await?;
    let (count, bytes): (i64, i64) = sqlx::query_as("SELECT COUNT(*), CAST(COALESCE(SUM(size), 0) AS SIGNED) FROM dm_mailbox WHERE to_device = ?").bind(&req.to).fetch_one(&st.db).await?;
    if count >= MAIL_COUNT || bytes + blob.len() as i64 > MAIL_BYTES {
        return Err(ApiError::too_many());
    }
    sqlx::query("INSERT IGNORE INTO dm_mailbox (to_device, from_device, from_user, dedup, size, data, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(&req.to)
        .bind(from)
        .bind(ctx.user_id)
        .bind(&req.key)
        .bind(blob.len() as u32)
        .bind(&blob)
        .bind(now)
        .execute(&st.db)
        .await?;
    // a device that is online but has no direct link yet reads it at once
    st.hub.send_to(&req.to, target, &json!({"type": "dm.sync"}));
    Ok(Json(json!({})))
}

/// What waits for this device (the oldest first, a page at a time).
pub async fn mailbox_get(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let me = ctx.device_id.as_deref().ok_or_else(ApiError::unauthorized)?;
    let waiting: Vec<(u64, u32)> = sqlx::query_as("SELECT id, size FROM dm_mailbox WHERE to_device = ? ORDER BY id LIMIT ?").bind(me).bind(MAIL_PAGE_ITEMS + 1).fetch_all(&st.db).await?;
    let mut ids = Vec::new();
    let mut total = 0u64;
    for (id, size) in waiting.iter().take(MAIL_PAGE_ITEMS as usize) {
        if !ids.is_empty() && total + u64::from(*size) > MAIL_PAGE_BYTES {
            break;
        }
        total += u64::from(*size);
        ids.push(*id);
    }
    let more = waiting.len() > ids.len();
    let mut items = Vec::new();
    for id in ids {
        let row: Option<(String, u64, String, Vec<u8>)> = sqlx::query_as("SELECT from_device, from_user, dedup, data FROM dm_mailbox WHERE id = ? AND to_device = ?").bind(id).bind(me).fetch_optional(&st.db).await?;
        if let Some((from_device, from_user, key, data)) = row {
            items.push(json!({"id": id, "from_device": from_device, "from_user": from_user, "key": key, "blob": STANDARD.encode(data)}));
        }
    }
    Ok(Json(json!({"items": items, "more": more})))
}

#[derive(Deserialize)]
pub struct MailAck {
    ids: Vec<u64>,
}

/// The device has taken these in: they are deleted.
pub async fn mailbox_ack(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<MailAck>) -> ApiResult<Json<Value>> {
    let me = ctx.device_id.as_deref().ok_or_else(ApiError::unauthorized)?;
    for id in req.ids.iter().take(200) {
        sqlx::query("DELETE FROM dm_mailbox WHERE id = ? AND to_device = ?").bind(id).bind(me).execute(&st.db).await?;
    }
    Ok(Json(json!({})))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

//! Team chat discovery and rendezvous only. No message, receipt or relay endpoint.
use crate::{
    auth::Auth,
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{extract::State, Json};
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

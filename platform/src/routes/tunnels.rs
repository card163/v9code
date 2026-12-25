use std::{sync::Arc, time::Duration};

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    auth::Auth,
    db,
    error::{ApiError, ApiResult},
    hub::Tunnel,
    state::AppState,
    util::{clip, iso, now},
};

/// Both devices must have connected to the relay within this long (the first time two devices meet, their
/// owner compares a safety code on both before the controlled one answers).
pub const ATTACH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
pub struct CreateReq {
    /// The device to control.
    to: String,
    /// What the relay is for (`acp`, `terminal` …), passed to the controlled device.
    #[serde(default)]
    purpose: String,
}

/// The controlling device asks for a relay to another device of the same account. The controlled
/// device is told over its control connection; then both open `/ws/tunnel/{id}`.
pub async fn create(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<CreateReq>) -> ApiResult<Json<serde_json::Value>> {
    let from = ctx.device_id.clone().ok_or_else(|| ApiError::bad("this token is not bound to a device; sign in with a device"))?;
    if req.to == from {
        return Err(ApiError::bad("a device cannot control itself"));
    }
    let target = db::device_by_id(&st.db, ctx.user_id, &req.to).await?.ok_or_else(|| ApiError::not_found("no such device"))?;
    if target.kind != "client" || !target.allow_remote {
        return Err(ApiError::forbidden("remote control is off on that device"));
    }
    let source = db::device_by_id(&st.db, ctx.user_id, &from).await?.ok_or_else(|| ApiError::not_found("your device was unbound"))?;
    // what crosses the relay is end-to-end encrypted with these keys: a device without one cannot take part
    let (Some(from_key), Some(to_key)) = (source.public_key.clone(), target.public_key.clone()) else {
        return Err(ApiError::conflict("no_device_key", "both devices need the current app version to be controlled remotely (they have no encryption key yet)"));
    };
    if !st.hub.is_online(&target.id) {
        return Err(ApiError::conflict("device_offline", "that device is offline"));
    }
    let purpose = clip(&req.purpose, 32);

    let t = st.hub.create_tunnel(ctx.user_id, &from, &target.id, &purpose).map_err(|m| ApiError::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "too_many_tunnels", m))?;
    sqlx::query("INSERT INTO tunnels (id, user_id, from_device, to_device, purpose, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&t.id)
        .bind(ctx.user_id)
        .bind(&from)
        .bind(&target.id)
        .bind(&purpose)
        .bind(t.created_at)
        .execute(&st.db)
        .await?;

    let told = st.hub.send_to(
        &target.id,
        ctx.user_id,
        &json!({
            "type": "tunnel.incoming",
            "tunnel": t.id,
            "from": from,
            "from_name": source.name,
            "from_platform": source.platform,
            "from_public_key": from_key,
            "purpose": purpose,
            "ws": format!("/ws/tunnel/{}", t.id),
            "expires_in": ATTACH_TIMEOUT.as_secs(),
        }),
    );
    if !told {
        t.end("device-offline");
        finish(&st, &t).await;
        return Err(ApiError::conflict("device_offline", "that device just went offline"));
    }

    // a relay nobody joins does not linger
    let st2 = st.clone();
    let t2 = t.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ATTACH_TIMEOUT).await;
        if !t2.both_attached() {
            t2.end("timeout");
        }
        if t2.live() == 0 {
            finish(&st2, &t2).await;
        }
    });

    Ok(Json(json!({
        "tunnel": t.id,
        "ws": format!("/ws/tunnel/{}", t.id),
        "expires_in": ATTACH_TIMEOUT.as_secs(),
        "peer_public_key": to_key,
    })))
}

/// Takes the relay out of the registry and writes its record. Safe to call more than once.
pub async fn finish(st: &AppState, t: &Arc<Tunnel>) {
    if !st.hub.finish(t) {
        return;
    }
    let reason = {
        let r = t.reason();
        if r.is_empty() {
            "closed".to_string()
        } else {
            r
        }
    };
    let r = sqlx::query("UPDATE tunnels SET ended_at = ?, bytes_ab = ?, bytes_ba = ?, end_reason = ? WHERE id = ?")
        .bind(now())
        .bind(t.bytes_ab())
        .bind(t.bytes_ba())
        .bind(reason)
        .bind(&t.id)
        .execute(&st.db)
        .await;
    if let Err(e) = r {
        tracing::warn!("recording relay {}: {e}", t.id);
    }
}

/// Relays open right now, and the last few that ended.
pub async fn list(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    let active: Vec<_> = st
        .hub
        .tunnels_of(ctx.user_id)
        .iter()
        .map(|t| {
            json!({
                "tunnel": t.id, "from": t.a, "to": t.b, "purpose": t.purpose,
                "created_at": iso(t.created_at), "connected": t.both_attached(),
                "bytes_ab": t.bytes_ab(), "bytes_ba": t.bytes_ba(),
            })
        })
        .collect();
    type Row = (String, String, String, String, chrono::NaiveDateTime, Option<chrono::NaiveDateTime>, Option<String>, u64, u64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, from_device, to_device, purpose, created_at, ended_at, end_reason, bytes_ab, bytes_ba FROM tunnels WHERE user_id = ? AND ended_at IS NOT NULL ORDER BY created_at DESC LIMIT 50",
    )
    .bind(ctx.user_id)
    .fetch_all(&st.db)
    .await?;
    let recent: Vec<_> = rows
        .into_iter()
        .map(|(id, from, to, purpose, created, ended, reason, ab, ba)| {
            json!({
                "tunnel": id, "from": from, "to": to, "purpose": purpose,
                "created_at": iso(created), "ended_at": ended.map(iso), "end_reason": reason,
                "bytes_ab": ab, "bytes_ba": ba,
            })
        })
        .collect();
    Ok(Json(json!({ "active": active, "recent": recent })))
}

fn mine(st: &AppState, ctx: &crate::auth::AuthCtx, id: &str) -> ApiResult<Arc<Tunnel>> {
    let t = st.hub.tunnel(id).filter(|t| t.user_id == ctx.user_id).ok_or_else(|| ApiError::not_found("no such relay"))?;
    Ok(t)
}

/// Either side closes the relay.
pub async fn close(State(st): State<AppState>, Auth(ctx): Auth, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let t = mine(&st, &ctx, &id)?;
    t.end("closed");
    if t.live() == 0 {
        finish(&st, &t).await;
    }
    Ok(Json(json!({ "ok": true })))
}

/// The controlled device refuses an incoming request.
pub async fn reject(State(st): State<AppState>, Auth(ctx): Auth, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let t = mine(&st, &ctx, &id)?;
    if ctx.device_id.as_deref() != Some(t.b.as_str()) {
        return Err(ApiError::forbidden("only the controlled device can reject"));
    }
    t.end("rejected");
    if t.live() == 0 {
        finish(&st, &t).await;
    }
    Ok(Json(json!({ "ok": true })))
}

/// The STUN servers a device uses to learn its public address before it tries a direct connection.
pub async fn stun(State(st): State<AppState>, Auth(_): Auth) -> Json<serde_json::Value> {
    Json(json!({ "servers": st.cfg.stun_servers }))
}

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    auth::Auth,
    db::{self, DeviceOut, UserOut},
    error::{ApiError, ApiResult},
    state::AppState,
    util::clip,
};

pub async fn me(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    let out: UserOut = db::user_out(&st.db, &user).await?;
    let device: Option<DeviceOut> = match &ctx.device_id {
        Some(id) => db::device_by_id(&st.db, ctx.user_id, id).await?.map(|d| d.out(st.hub.is_online(&d.id))),
        None => None,
    };
    Ok(Json(json!({ "user": out, "device": device })))
}

pub async fn list(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    let online = st.hub.online_of(ctx.user_id);
    let devices: Vec<DeviceOut> = db::devices_of(&st.db, ctx.user_id).await?.iter().map(|d| d.out(online.contains(&d.id))).collect();
    Ok(Json(json!({ "devices": devices, "current": ctx.device_id, "pushProviders":st.push_enabled.get() })))
}

#[derive(Deserialize)]
pub struct PatchDevice {
    name: Option<String>,
    allow_remote: Option<bool>,
    /// A device registers (or replaces) its own encryption key; nobody else's.
    public_key: Option<String>,
    /// A device reports the version of its app after an update (the sign-in is only made once).
    app_version: Option<String>,
    device_icon: Option<String>,
}

pub async fn patch(State(st): State<AppState>, Auth(ctx): Auth, Path(id): Path<String>, Json(req): Json<PatchDevice>) -> ApiResult<Json<DeviceOut>> {
    let dev = db::device_by_id(&st.db, ctx.user_id, &id).await?.ok_or_else(|| ApiError::not_found("no such device"))?;
    if let Some(icon) = req.device_icon.as_deref() {
        if ctx.device_id.as_deref() != Some(dev.id.as_str()) {
            return Err(ApiError::forbidden("a device can only set its own icon"));
        }
        if !matches!(icon, "" | "cat" | "panda" | "rabbit" | "bear" | "frog" | "chick" | "pig" | "koala") {
            return Err(ApiError::bad("unknown device icon"));
        }
        sqlx::query("UPDATE devices SET device_icon = ? WHERE id = ?").bind(icon).bind(&dev.id).execute(&st.db).await?;
    }
    if let Some(name) = req.name.as_deref() {
        let name = clip(name, 100);
        if name.is_empty() {
            return Err(ApiError::bad("name must not be empty"));
        }
        sqlx::query("UPDATE devices SET name = ? WHERE id = ?").bind(name).bind(&dev.id).execute(&st.db).await?;
    }
    if let Some(key) = req.public_key.as_deref() {
        if ctx.device_id.as_deref() != Some(dev.id.as_str()) {
            return Err(ApiError::forbidden("a device can only set its own key"));
        }
        if !db::valid_public_key(key) {
            return Err(ApiError::bad("public_key must be a 32 byte X25519 key, base64url without padding"));
        }
        sqlx::query("UPDATE devices SET public_key = ? WHERE id = ?").bind(key).bind(&dev.id).execute(&st.db).await?;
    }
    if let Some(version) = req.app_version.as_deref() {
        if ctx.device_id.as_deref() != Some(dev.id.as_str()) {
            return Err(ApiError::forbidden("a device can only set its own version"));
        }
        sqlx::query("UPDATE devices SET app_version = ? WHERE id = ?").bind(clip(version, 32)).bind(&dev.id).execute(&st.db).await?;
    }
    if let Some(allow) = req.allow_remote {
        if allow && dev.kind != "client" {
            return Err(ApiError::bad("only app clients can be controlled remotely"));
        }
        sqlx::query("UPDATE devices SET allow_remote = ? WHERE id = ?").bind(allow).bind(&dev.id).execute(&st.db).await?;
        if !allow {
            // turning remote control off ends what is running now
            for t in st.hub.tunnels_of(ctx.user_id) {
                if t.b == dev.id {
                    t.end("remote-control-disabled");
                }
            }
        }
    }
    let dev = db::device_by_id(&st.db, ctx.user_id, &id).await?.ok_or_else(ApiError::internal)?;
    st.hub.broadcast_user(ctx.user_id, None, &json!({ "type": "devices.changed" }));
    Ok(Json(dev.out(st.hub.is_online(&dev.id))))
}

/// Unbinds a device: its tokens die with it and it is cut off now.
pub async fn unbind(State(st): State<AppState>, Auth(ctx): Auth, Path(id): Path<String>) -> ApiResult<Json<serde_json::Value>> {
    let dev = db::device_by_id(&st.db, ctx.user_id, &id).await?.ok_or_else(|| ApiError::not_found("no such device"))?;
    sqlx::query("DELETE FROM devices WHERE id = ?").bind(&dev.id).execute(&st.db).await?; // sessions follow by foreign key
    st.hub.kick_device(&dev.id, "device-unbound");
    st.hub.broadcast_user(ctx.user_id, Some(&dev.id), &json!({ "type": "devices.changed" }));
    Ok(Json(json!({ "ok": true })))
}

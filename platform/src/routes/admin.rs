//! Roles and platform-provided connections: what administrators manage, and what users read.

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::FromRow;

use crate::{
    auth::{Admin, Auth},
    error::{ApiError, ApiResult},
    state::AppState,
    util::{clip, iso, now},
};

#[derive(FromRow)]
struct PresetRow {
    id: u64,
    name: String,
    address: String,
    token: String,
    agent: String,
    enabled: bool,
}

/// What a signed-in user is given: the connection itself, address and token included. The client keeps it
/// in its own database and connects to the proxy directly, not through the platform. (`/ws/preset/{id}` still
/// relays for clients that have not been updated.)
#[derive(Serialize)]
struct PresetForUser {
    id: u64,
    name: String,
    agent: String,
    address: String,
    token: String,
}

/// The connections an administrator gave this user, and that are switched on.
pub async fn presets_for_user(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Value>> {
    let rows: Vec<PresetRow> = sqlx::query_as(
        "SELECT p.id, p.name, p.address, p.token, p.agent, p.enabled FROM preset_connections p
         JOIN user_presets up ON up.preset_id = p.id AND up.user_id = ? WHERE p.enabled = 1 ORDER BY p.id",
    )
    .bind(ctx.user_id)
    .fetch_all(&st.db)
    .await?;
    let list: Vec<PresetForUser> = rows.into_iter().map(|r| PresetForUser { id: r.id, name: r.name, agent: r.agent, address: r.address, token: r.token }).collect();
    Ok(Json(json!({ "presets": list })))
}

// ------------------------------------------------------------------ users

#[derive(FromRow)]
struct UserListRow {
    id: u64,
    email: Option<String>,
    display_name: String,
    role: String,
    disabled: bool,
    allowed_efforts: Option<String>,
    created_at: chrono::NaiveDateTime,
    phone: Option<String>,
    devices: i64,
}

#[derive(Deserialize)]
pub struct UsersQuery {
    /// From 1.
    page: Option<u32>,
    /// 1 to 100, default 20.
    page_size: Option<u32>,
    /// Matches the name, the email, the phone number or the id.
    q: Option<String>,
}

/// `%`, `_` and `\` in what the administrator typed match themselves.
fn like_pattern(q: &str) -> String {
    let mut out = String::from("%");
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

pub async fn users(State(st): State<AppState>, Admin(_): Admin, Query(q): Query<UsersQuery>) -> ApiResult<Json<Value>> {
    let size = q.page_size.unwrap_or(20).clamp(1, 100);
    let page = q.page.unwrap_or(1).max(1);
    let term = q.q.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(|t| clip(t, 100));
    let like = term.as_deref().map(like_pattern).unwrap_or_default();
    let id = term.as_deref().and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
    let filter = if term.is_some() {
        "WHERE (u.display_name LIKE ? OR u.email LIKE ? OR u.id = ?
                OR EXISTS (SELECT 1 FROM oauth_identities i WHERE i.user_id = u.id AND i.provider = 'phone' AND i.provider_uid LIKE ?))"
    } else {
        ""
    };
    let count_sql = format!("SELECT COUNT(*) FROM users u {filter}");
    let mut count = sqlx::query_scalar::<_, i64>(&count_sql);
    if term.is_some() {
        count = count.bind(&like).bind(&like).bind(id).bind(&like);
    }
    let total = count.fetch_one(&st.db).await?;
    let sql = format!(
        "SELECT u.id, u.email, u.display_name, u.role, u.disabled, u.allowed_efforts, u.created_at,
                (SELECT provider_uid FROM oauth_identities i WHERE i.user_id = u.id AND i.provider = 'phone' LIMIT 1) AS phone,
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS devices
         FROM users u {filter} ORDER BY u.id LIMIT ? OFFSET ?"
    );
    let mut query = sqlx::query_as::<_, UserListRow>(&sql);
    if term.is_some() {
        query = query.bind(&like).bind(&like).bind(id).bind(&like);
    }
    let rows = query.bind(size as i64).bind((page as i64 - 1) * size as i64).fetch_all(&st.db).await?;
    // which platform connections each of these users was given
    let mut given: std::collections::HashMap<u64, Vec<u64>> = Default::default();
    if !rows.is_empty() {
        let ids = rows.iter().map(|u| u.id.to_string()).collect::<Vec<_>>().join(","); // numbers only
        let pairs: Vec<(u64, u64)> = sqlx::query_as(&format!("SELECT user_id, preset_id FROM user_presets WHERE user_id IN ({ids}) ORDER BY preset_id")).fetch_all(&st.db).await?;
        for (user, preset) in pairs {
            given.entry(user).or_default().push(preset);
        }
    }
    let users: Vec<Value> = rows
        .into_iter()
        .map(|u| {
            json!({
                "id": u.id, "email": u.email, "phone": u.phone.as_deref().map(crate::sms::mask_phone), "display_name": u.display_name,
                "role": u.role, "disabled": u.disabled, "devices": u.devices, "created_at": iso(u.created_at),
                "allowed_efforts": crate::db::limit_list(&u.allowed_efforts), "presets": given.get(&u.id).cloned().unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!({ "users": users, "total": total, "page": page, "page_size": size })))
}

#[derive(Deserialize)]
pub struct PatchUser {
    role: Option<String>,
    disabled: Option<bool>,
    /// The reasoning efforts the user may pick (an empty list removes the limit).
    allowed_efforts: Option<Vec<String>>,
    /// The platform connections the user may use (the whole list: what is not in it is taken away).
    presets: Option<Vec<u64>>,
}

/// Trimmed, no duplicates, bounded; None when there is nothing left (no limit).
fn clean_limit(list: &[String]) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for v in list.iter().map(|v| clip(v.trim(), 64)).filter(|v| !v.is_empty()).take(100) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&v)) {
            out.push(v);
        }
    }
    (!out.is_empty()).then(|| serde_json::to_string(&out).unwrap_or_default())
}

pub async fn patch_user(State(st): State<AppState>, Admin(ctx): Admin, Path(id): Path<u64>, Json(req): Json<PatchUser>) -> ApiResult<Json<Value>> {
    let target = crate::db::user_by_id(&st.db, id).await?.ok_or_else(|| ApiError::not_found("no such user"))?;
    let demote = req.role.as_deref().is_some_and(|r| r != "admin") && target.role == "admin";
    let disable = req.disabled == Some(true);
    if let Some(role) = req.role.as_deref() {
        if !matches!(role, "user" | "admin") {
            return Err(ApiError::bad("role must be user or admin"));
        }
    }
    // an administrator cannot lock themselves out, and the platform always keeps one
    if id == ctx.user_id && (demote || disable) {
        return Err(ApiError::conflict("self_lockout", "you cannot demote or disable yourself"));
    }
    if (demote || disable) && target.role == "admin" {
        let (others,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled = 0 AND id <> ?").bind(id).fetch_one(&st.db).await?;
        if others == 0 {
            return Err(ApiError::conflict("last_admin", "the platform needs at least one administrator"));
        }
    }
    if let Some(role) = req.role.as_deref() {
        sqlx::query("UPDATE users SET role = ? WHERE id = ?").bind(role).bind(id).execute(&st.db).await?;
    }
    if let Some(disabled) = req.disabled {
        sqlx::query("UPDATE users SET disabled = ? WHERE id = ?").bind(disabled).bind(id).execute(&st.db).await?;
        if disabled {
            // sign them out everywhere and cut their open connections
            sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(id).execute(&st.db).await?;
            for dev in crate::db::devices_of(&st.db, id).await? {
                st.hub.kick_device(&dev.id, "account-disabled");
            }
            st.hub.kick_preset_relays(id);
        }
    }
    if let Some(list) = &req.allowed_efforts {
        sqlx::query("UPDATE users SET allowed_efforts = ? WHERE id = ?").bind(clean_limit(list)).bind(id).execute(&st.db).await?;
    }
    if let Some(wanted) = &req.presets {
        let mut ids: Vec<u64> = wanted.clone();
        ids.sort_unstable();
        ids.dedup();
        let mut tx = st.db.begin().await?;
        for p in &ids {
            let known: Option<u64> = sqlx::query_scalar("SELECT id FROM preset_connections WHERE id = ?").bind(p).fetch_optional(&mut *tx).await?;
            if known.is_none() {
                return Err(ApiError::bad("unknown platform connection"));
            }
        }
        sqlx::query("DELETE FROM user_presets WHERE user_id = ?").bind(id).execute(&mut *tx).await?;
        for p in &ids {
            sqlx::query("INSERT INTO user_presets (user_id, preset_id) VALUES (?, ?)").bind(id).bind(p).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        // what was taken away stops at once; the user's clients read their list again
        st.hub.kick_user_presets(id, &ids);
        st.hub.broadcast_user(id, None, &json!({ "type": "presets.changed" }));
    }
    if req.allowed_efforts.is_some() || req.role.is_some() {
        // the user's open clients read their profile again
        st.hub.broadcast_user(id, None, &json!({ "type": "me.changed" }));
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------- presets

#[derive(Deserialize)]
pub struct PresetIn {
    name: Option<String>,
    address: Option<String>,
    token: Option<String>,
    agent: Option<String>,
    enabled: Option<bool>,
}

fn preset_out(r: &PresetRow) -> Value {
    // the token is never sent back, not even to an administrator
    json!({ "id": r.id, "name": r.name, "address": r.address, "agent": r.agent, "enabled": r.enabled, "has_token": !r.token.is_empty() })
}

pub async fn presets(State(st): State<AppState>, Admin(_): Admin) -> ApiResult<Json<Value>> {
    let rows: Vec<PresetRow> = sqlx::query_as("SELECT id, name, address, token, agent, enabled FROM preset_connections ORDER BY id").fetch_all(&st.db).await?;
    Ok(Json(json!({ "presets": rows.iter().map(preset_out).collect::<Vec<_>>() })))
}

fn check_address(a: &str) -> ApiResult<()> {
    if a.len() > 255 {
        return Err(ApiError::bad("address is too long"));
    }
    crate::relay::upstream_base(a).map(|_| ()).map_err(ApiError::bad)
}

pub async fn create_preset(State(st): State<AppState>, Admin(_): Admin, Json(req): Json<PresetIn>) -> ApiResult<Json<Value>> {
    let address = req.address.as_deref().map(str::trim).unwrap_or_default().to_string();
    check_address(&address)?;
    let token = req.token.unwrap_or_default();
    if token.is_empty() || token.len() > 255 {
        return Err(ApiError::bad("token is required"));
    }
    let name = clip(req.name.as_deref().unwrap_or_default(), 100);
    if name.is_empty() {
        return Err(ApiError::bad("name is required"));
    }
    let r = sqlx::query("INSERT INTO preset_connections (name, address, token, agent, enabled, created_at) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&name)
        .bind(&address)
        .bind(&token)
        .bind(clip(req.agent.as_deref().unwrap_or_default(), 100))
        .bind(req.enabled.unwrap_or(true))
        .bind(now())
        .execute(&st.db)
        .await?;
    changed(&st).await;
    Ok(Json(json!({ "id": r.last_insert_id() })))
}

pub async fn patch_preset(State(st): State<AppState>, Admin(_): Admin, Path(id): Path<u64>, Json(req): Json<PresetIn>) -> ApiResult<Json<Value>> {
    let row: PresetRow = sqlx::query_as("SELECT id, name, address, token, agent, enabled FROM preset_connections WHERE id = ?").bind(id).fetch_optional(&st.db).await?.ok_or_else(|| ApiError::not_found("no such preset"))?;
    let name = req.name.as_deref().map(|n| clip(n, 100)).unwrap_or(row.name);
    let address = req.address.as_deref().map(|a| a.trim().to_string()).unwrap_or(row.address);
    check_address(&address)?;
    if name.is_empty() {
        return Err(ApiError::bad("name must not be empty"));
    }
    // an empty or missing token leaves the stored one
    let token = req.token.filter(|t| !t.is_empty()).unwrap_or(row.token);
    let agent = req.agent.as_deref().map(|a| clip(a, 100)).unwrap_or(row.agent);
    let enabled = req.enabled.unwrap_or(row.enabled);
    sqlx::query("UPDATE preset_connections SET name = ?, address = ?, token = ?, agent = ?, enabled = ? WHERE id = ?")
        .bind(name)
        .bind(address)
        .bind(token)
        .bind(agent)
        .bind(enabled)
        .bind(id)
        .execute(&st.db)
        .await?;
    if !enabled {
        st.hub.kick_preset_all(id);
    }
    changed(&st).await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_preset(State(st): State<AppState>, Admin(_): Admin, Path(id): Path<u64>) -> ApiResult<Json<Value>> {
    sqlx::query("DELETE FROM preset_connections WHERE id = ?").bind(id).execute(&st.db).await?;
    st.hub.kick_preset_all(id);
    changed(&st).await;
    Ok(Json(json!({ "ok": true })))
}

/// Tells every signed-in client to read the list again.
async fn changed(st: &AppState) {
    st.hub.broadcast_all(&json!({ "type": "presets.changed" }));
}

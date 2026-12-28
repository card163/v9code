//! The user's own name and picture.
use axum::{extract::State, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;

use crate::{
    auth::Auth,
    cos, db,
    error::{ApiError, ApiResult},
    state::AppState,
};

/// A name is at most this many characters.
const NAME_MAX: usize = 15;
/// A picture is at most this many bytes: the app shrinks it before it is sent.
pub const PICTURE_MAX_BYTES: usize = 100 * 1024;

#[derive(Deserialize)]
pub struct PatchMe {
    display_name: Option<String>,
}

/// Everyone who sees this user in a team, and the user's own devices, are told to read again: names and pictures
/// in the teams and in the list of people to talk to come from the account.
async fn tell_teammates(st: &AppState, user: u64) {
    let ids: Vec<u64> = sqlx::query_scalar(
        "SELECT DISTINCT b.user_id FROM team_members a JOIN team_members b ON a.team_id = b.team_id WHERE a.user_id = ? AND a.approved AND b.approved",
    )
    .bind(user)
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    for id in ids.into_iter().chain(std::iter::once(user)) {
        st.hub.broadcast_user(id, None, &serde_json::json!({"type": "teams.changed", "kind": "sync", "body": ""}));
        st.hub.broadcast_user(id, None, &serde_json::json!({"type": "dm.sync"}));
    }
}

async fn answer(st: &AppState, id: u64) -> ApiResult<Json<serde_json::Value>> {
    let user = db::user_by_id(&st.db, id).await?.ok_or_else(ApiError::unauthorized)?;
    let out = db::user_out(&st.db, &user).await?;
    Ok(Json(serde_json::json!({ "user": out })))
}

pub async fn patch_me(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<PatchMe>) -> ApiResult<Json<serde_json::Value>> {
    if let Some(name) = req.display_name {
        let name = name.trim();
        let count = name.chars().count();
        if count == 0 || count > NAME_MAX || name.chars().any(char::is_control) {
            return Err(ApiError::bad("the name must be 1 to 15 characters"));
        }
        sqlx::query("UPDATE users SET display_name = ? WHERE id = ?").bind(name).bind(ctx.user_id).execute(&st.db).await?;
        tell_teammates(&st, ctx.user_id).await;
    }
    answer(&st, ctx.user_id).await
}

#[derive(Deserialize)]
pub struct PutAvatar {
    /// The picture (JPEG or PNG) in base64.
    data: String,
}

/// The kind of picture the bytes are, by their first bytes: its extension and content type.
pub fn picture_kind(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(("png", "image/png"))
    } else {
        None
    }
}

/// Removes the file behind the picture an account had, unless it is the one it came with.
async fn forget(st: &AppState, user: u64, old: Option<String>) {
    let (Some(cfg), Some(old)) = (&st.cfg.cos, old) else { return };
    let original: Option<String> = sqlx::query_scalar("SELECT avatar_original FROM users WHERE id = ?").bind(user).fetch_optional(&st.db).await.ok().flatten().flatten();
    if original.as_deref() == Some(old.as_str()) {
        return;
    }
    // only files under this user's own folder
    if let Some(key) = cos::key_of(cfg, &old).filter(|k| k.starts_with(&format!("avatars/{user}/"))) {
        cos::delete(&st.http_files, cfg, key).await;
    }
}

pub async fn put_avatar(State(st): State<AppState>, Auth(ctx): Auth, Json(req): Json<PutAvatar>) -> ApiResult<Json<serde_json::Value>> {
    let Some(cfg) = st.cfg.cos.as_ref() else {
        return Err(ApiError::bad("picture storage is not set up on this platform"));
    };
    let bytes = STANDARD.decode(req.data.trim()).ok().filter(|b| !b.is_empty() && b.len() <= PICTURE_MAX_BYTES).ok_or_else(|| ApiError::bad("the picture must be at most 100 KB"))?;
    let (ext, content_type) = picture_kind(&bytes).ok_or_else(|| ApiError::bad("the picture must be a JPEG or a PNG"))?;
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    // the first time a picture is chosen, what the account had is kept to go back to
    sqlx::query("UPDATE users SET avatar_original = avatar_url WHERE id = ? AND avatar_original IS NULL AND avatar_url IS NOT NULL").bind(ctx.user_id).execute(&st.db).await?;
    let key = format!("avatars/{}/{}-{}.{ext}", ctx.user_id, chrono::Utc::now().timestamp(), &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let url = cos::put(&st.http_files, cfg, &key, content_type, bytes).await.map_err(|e| {
        tracing::error!("storing a picture: {e}");
        ApiError::bad("the picture could not be stored, please try again")
    })?;
    sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ?").bind(&url).bind(ctx.user_id).execute(&st.db).await?;
    forget(&st, ctx.user_id, user.avatar_url).await;
    tell_teammates(&st, ctx.user_id).await;
    answer(&st, ctx.user_id).await
}

/// Puts back the picture the account came with.
pub async fn reset_avatar(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<serde_json::Value>> {
    let user = db::user_by_id(&st.db, ctx.user_id).await?.ok_or_else(ApiError::unauthorized)?;
    let original: Option<String> = sqlx::query_scalar("SELECT avatar_original FROM users WHERE id = ?").bind(ctx.user_id).fetch_optional(&st.db).await?.flatten();
    let original = original.ok_or_else(|| ApiError::not_found("this account has no original picture"))?;
    sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ?").bind(&original).bind(ctx.user_id).execute(&st.db).await?;
    forget(&st, ctx.user_id, user.avatar_url).await;
    tell_teammates(&st, ctx.user_id).await;
    answer(&st, ctx.user_id).await
}

/// A new account's picture from GitHub or Google is copied to our storage, so that it stays when the provider
/// changes or removes it, and can be put back later. Until the copy is there the provider's address is used.
pub async fn archive_original(st: AppState, user: u64, from: String) {
    let Some(cfg) = st.cfg.cos.as_ref() else { return };
    let Ok(url) = reqwest::Url::parse(&from) else { return };
    let host = url.host_str().unwrap_or_default();
    // the address comes from a provider's answer: only their own picture hosts are fetched
    if url.scheme() != "https" || !(host.ends_with(".githubusercontent.com") || host.ends_with(".googleusercontent.com")) {
        return;
    }
    let client = if host.ends_with(".googleusercontent.com") { &st.http_google } else { &st.http_github };
    let fetched = async {
        let r = client.get(url).send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() || r.content_length().is_some_and(|n| n > 1 << 20) {
            return Err(format!("status {}", r.status()));
        }
        let bytes = r.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > 1 << 20 {
            return Err("too large".to_string());
        }
        Ok(bytes.to_vec())
    }
    .await;
    let bytes = match fetched {
        Ok(b) => b,
        Err(e) => return tracing::warn!("fetching the picture of user {user}: {e}"),
    };
    let Some((ext, content_type)) = picture_kind(&bytes) else { return };
    let key = format!("avatars/{user}/original.{ext}");
    let stored = match cos::put(&st.http_files, cfg, &key, content_type, bytes).await {
        Ok(u) => u,
        Err(e) => return tracing::warn!("storing the picture of user {user}: {e}"),
    };
    // only where nothing changed meanwhile
    let _ = sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ? AND avatar_url = ?").bind(&stored).bind(user).bind(&from).execute(&st.db).await;
    let _ = sqlx::query("UPDATE users SET avatar_original = ? WHERE id = ? AND avatar_original = ?").bind(&stored).bind(user).bind(&from).execute(&st.db).await;
}

#[cfg(test)]
mod tests {
    use super::picture_kind;

    #[test]
    fn a_picture_is_known_by_its_first_bytes() {
        assert_eq!(picture_kind(&[0xff, 0xd8, 0xff, 0xe0, 0]), Some(("jpg", "image/jpeg")));
        assert_eq!(picture_kind(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1]), Some(("png", "image/png")));
        assert_eq!(picture_kind(b"<svg onload=alert(1)>"), None);
        assert_eq!(picture_kind(b"GIF89a"), None);
    }
}

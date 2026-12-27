use axum::{extract::State, http::StatusCode, Json};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

use crate::{
    auth::Auth,
    db,
    error::{ApiError, ApiResult},
    state::AppState,
    util::gravatar_url,
};

#[derive(Deserialize, Serialize)]
pub struct Picture {
    url: String,
    rgba: String,
}

async fn source(st: &AppState, id: u64) -> ApiResult<String> {
    let user = db::user_by_id(&st.db, id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    user.email
        .as_deref()
        .filter(|_| user.email_verified && user.avatar_url.is_none())
        .map(gravatar_url)
        .ok_or_else(|| ApiError::not_found("no Gravatar"))
}

pub async fn get(State(st): State<AppState>, Auth(ctx): Auth) -> ApiResult<Json<Picture>> {
    let url = source(&st, ctx.user_id).await?;
    let pixels: Vec<u8> =
        sqlx::query_scalar("SELECT rgba FROM gravatars WHERE user_id = ? AND source_url = ?")
            .bind(ctx.user_id)
            .bind(url.as_bytes())
            .fetch_optional(&st.db)
            .await?
            .ok_or_else(|| ApiError::not_found("no cached Gravatar"))?;
    Ok(Json(Picture {
        url,
        rgba: STANDARD.encode(pixels),
    }))
}

pub async fn put(
    State(st): State<AppState>,
    Auth(ctx): Auth,
    Json(pic): Json<Picture>,
) -> ApiResult<StatusCode> {
    if source(&st, ctx.user_id).await? != pic.url {
        return Err(ApiError::bad("Gravatar address changed"));
    }
    // Fixed-size pixels keep storage bounded and never require decoding untrusted image formats.
    let pixels = STANDARD
        .decode(pic.rgba)
        .ok()
        .filter(|p| p.len() == 96 * 96 * 4)
        .ok_or_else(|| ApiError::bad("expected a 96x96 RGBA picture"))?;
    sqlx::query("INSERT INTO gravatars (user_id, source_url, rgba) VALUES (?, ?, ?) ON DUPLICATE KEY UPDATE source_url = ?, rgba = ?")
        .bind(ctx.user_id).bind(pic.url.as_bytes()).bind(&pixels).bind(pic.url.as_bytes()).bind(&pixels)
        .execute(&st.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

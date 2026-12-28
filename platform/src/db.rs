use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlPool};

use crate::error::{ApiError, ApiResult};
use crate::util::{clip, iso, now};

pub const MAX_DEVICES_PER_USER: i64 = 50;

#[derive(FromRow, Clone)]
pub struct UserRow {
    pub id: u64,
    pub email: Option<String>,
    pub email_verified: bool,
    pub password_hash: Option<String>,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub created_at: NaiveDateTime,
    pub role: String,
    pub disabled: bool,
    pub allowed_efforts: Option<String>,
}

/// A stored limit (a JSON array of strings) as a list; anything else is no limit.
pub fn limit_list(stored: &Option<String>) -> Vec<String> {
    stored.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

#[derive(FromRow, Clone)]
pub struct DeviceRow {
    pub id: String,
    pub user_id: u64,
    pub client_key: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub device_icon: String,
    pub kind: String,
    pub allow_remote: bool,
    pub created_at: NaiveDateTime,
    pub last_seen_at: NaiveDateTime,
    pub last_ip: Option<String>,
    pub public_key: Option<String>,
}

/// What a client says about itself when it signs in.
#[derive(Deserialize, Clone, Debug)]
pub struct DeviceInfo {
    /// Random id the client makes once and keeps (8 to 64 of `A-Za-z0-9._-`). The same user and key is the same device.
    pub client_key: String,
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub app_version: String,
    /// `client` (the desktop app, can be controlled) or `web` (a browser page, cannot).
    #[serde(default)]
    pub kind: Option<String>,
    /// The device's long-term X25519 public key, base64url without padding (43 characters). Devices
    /// encrypt what they send each other with it, so the relay cannot read it.
    #[serde(default)]
    pub public_key: Option<String>,
    /// The `client_key` this device used before it began to send a fingerprint of the hardware: its record is
    /// moved to the new key, so the change does not make a second device.
    #[serde(default)]
    pub previous_client_key: Option<String>,
}

#[derive(Serialize)]
pub struct UserOut {
    pub id: u64,
    pub email: Option<String>,
    pub email_verified: bool,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub has_password: bool,
    pub providers: Vec<String>,
    /// The phone number the account signs in with, masked (`138****8000`).
    pub phone: Option<String>,
    /// `user` or `admin`.
    pub role: String,
    /// The reasoning efforts the user may pick; empty: any.
    pub allowed_efforts: Vec<String>,
    /// The picture the account came with can be put back (the user has chosen another).
    pub avatar_resettable: bool,
    pub created_at: String,
}

#[derive(Serialize, Clone)]
pub struct DeviceOut {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub device_icon: String,
    pub kind: String,
    pub allow_remote: bool,
    pub online: bool,
    /// What the other devices of the account encrypt to; None for a device that has none yet (and web pages).
    pub public_key: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
}

impl DeviceRow {
    pub fn out(&self, online: bool) -> DeviceOut {
        DeviceOut {
            id: self.id.clone(),
            name: self.name.clone(),
            platform: self.platform.clone(),
            app_version: self.app_version.clone(),
            device_icon: self.device_icon.clone(),
            kind: self.kind.clone(),
            allow_remote: self.allow_remote,
            online,
            public_key: self.public_key.clone(),
            created_at: iso(self.created_at),
            last_seen_at: iso(self.last_seen_at),
        }
    }
}

pub fn is_duplicate(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.is_unique_violation())
}

// ---------------------------------------------------------------- users

pub async fn user_by_id(pool: &MySqlPool, id: u64) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM users WHERE id = ?").bind(id).fetch_optional(pool).await
}

pub async fn user_by_email(pool: &MySqlPool, email: &str) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM users WHERE email = ?").bind(email).fetch_optional(pool).await
}

pub async fn insert_user(
    pool: &MySqlPool,
    email: Option<&str>,
    password_hash: Option<&str>,
    display_name: &str,
    email_verified: bool,
    avatar_url: Option<&str>,
) -> Result<u64, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO users (email, email_verified, password_hash, display_name, avatar_url, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(email)
    .bind(email_verified)
    .bind(password_hash)
    .bind(display_name)
    .bind(avatar_url)
    .bind(now())
    .execute(pool)
    .await?;
    Ok(r.last_insert_id())
}

pub async fn providers_of(pool: &MySqlPool, user_id: u64) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT provider FROM oauth_identities WHERE user_id = ? ORDER BY provider").bind(user_id).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

pub async fn phone_of(pool: &MySqlPool, user_id: u64) -> Result<Option<String>, sqlx::Error> {
    let row: Option<(String,)> = sqlx::query_as("SELECT provider_uid FROM oauth_identities WHERE user_id = ? AND provider = 'phone'").bind(user_id).fetch_optional(pool).await?;
    Ok(row.map(|r| r.0))
}

pub fn account_picture(url: Option<String>, email: Option<&str>, verified: bool) -> Option<String> {
    url.or_else(|| email.filter(|_| verified).map(crate::util::gravatar_url))
}

pub async fn user_out(pool: &MySqlPool, u: &UserRow) -> Result<UserOut, sqlx::Error> {
    Ok(UserOut {
        id: u.id,
        email: u.email.clone(),
        email_verified: u.email_verified,
        display_name: u.display_name.clone(),
        // no picture from the provider: the Gravatar of the verified address, if there is one
        avatar_url: account_picture(u.avatar_url.clone(), u.email.as_deref(), u.email_verified),
        has_password: u.password_hash.is_some(),
        providers: providers_of(pool, u.id).await?.into_iter().filter(|p| p != "phone").collect(),
        phone: phone_of(pool, u.id).await?.map(|p| crate::sms::mask_phone(&p)),
        role: u.role.clone(),
        allowed_efforts: limit_list(&u.allowed_efforts),
        avatar_resettable: {
            let original: Option<String> = sqlx::query_scalar("SELECT avatar_original FROM users WHERE id = ?").bind(u.id).fetch_optional(pool).await?.flatten();
            original.is_some() && original != u.avatar_url
        },
        created_at: iso(u.created_at),
    })
}

pub async fn identity_user(pool: &MySqlPool, provider: &str, uid: &str) -> Result<Option<u64>, sqlx::Error> {
    let row: Option<(u64,)> =
        sqlx::query_as("SELECT user_id FROM oauth_identities WHERE provider = ? AND provider_uid = ?").bind(provider).bind(uid).fetch_optional(pool).await?;
    Ok(row.map(|r| r.0))
}

pub async fn insert_identity(pool: &MySqlPool, user_id: u64, provider: &str, uid: &str, email: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO oauth_identities (user_id, provider, provider_uid, email, created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(user_id)
        .bind(provider)
        .bind(uid)
        .bind(email)
        .bind(now())
        .execute(pool)
        .await?;
    Ok(())
}

// -------------------------------------------------------------- devices

/// 32 bytes as base64url without padding; all zeros is a weak point of the curve, never a real key.
pub fn valid_public_key(k: &str) -> bool {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    k.len() == 43 && URL_SAFE_NO_PAD.decode(k).is_ok_and(|b| b.len() == 32 && b.iter().any(|&x| x != 0))
}

fn valid_client_key(k: &str) -> bool {
    (8..=64).contains(&k.len()) && k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Binds the device to the user: the same `client_key` signs in as the same device, a new one is added.
pub async fn bind_device(pool: &MySqlPool, user_id: u64, info: &DeviceInfo, ip: &str) -> ApiResult<DeviceRow> {
    if !valid_client_key(&info.client_key) {
        return Err(ApiError::bad("device.client_key must be 8 to 64 characters of A-Z a-z 0-9 . _ -"));
    }
    let name = clip(&info.name, 100);
    if name.is_empty() {
        return Err(ApiError::bad("device.name is required"));
    }
    let kind = match info.kind.as_deref() {
        None | Some("client") => "client",
        Some("web") => "web",
        Some(_) => return Err(ApiError::bad("device.kind must be client or web")),
    };
    let platform = clip(&info.platform, 32);
    let version = clip(&info.app_version, 32);
    let public_key = match info.public_key.as_deref() {
        None | Some("") => None,
        Some(k) if valid_public_key(k) => Some(k),
        Some(_) => return Err(ApiError::bad("device.public_key must be a 32 byte X25519 key, base64url without padding")),
    };
    let now = now();

    let mut existing: Option<DeviceRow> = sqlx::query_as("SELECT * FROM devices WHERE user_id = ? AND client_key = ?")
        .bind(user_id)
        .bind(&info.client_key)
        .fetch_optional(pool)
        .await?;
    // a device that moves to a hardware fingerprint keeps its record (and so its id, which the other devices have trusted)
    if existing.is_none() {
        if let Some(old) = info.previous_client_key.as_deref().filter(|k| valid_client_key(k) && *k != info.client_key) {
            let moved = sqlx::query("UPDATE devices SET client_key = ? WHERE user_id = ? AND client_key = ?").bind(&info.client_key).bind(user_id).bind(old).execute(pool).await?;
            if moved.rows_affected() == 1 {
                existing = sqlx::query_as("SELECT * FROM devices WHERE user_id = ? AND client_key = ?").bind(user_id).bind(&info.client_key).fetch_optional(pool).await?;
            }
        }
    }
    if let Some(d) = existing {
        // a sign-in without a key (an older app) leaves the key the device registered before
        sqlx::query("UPDATE devices SET name = ?, platform = ?, app_version = ?, kind = ?, last_seen_at = ?, last_ip = ?, public_key = COALESCE(?, public_key) WHERE id = ?")
            .bind(&name)
            .bind(&platform)
            .bind(&version)
            .bind(kind)
            .bind(now)
            .bind(ip)
            .bind(public_key)
            .bind(&d.id)
            .execute(pool)
            .await?;
        return device_by_id(pool, user_id, &d.id).await?.ok_or_else(ApiError::internal);
    }

    let (mut count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM devices WHERE user_id = ?").bind(user_id).fetch_one(pool).await?;
    // A phone that signs in again with a new key (the app was reinstalled) must not be turned away by the phones
    // it used before: at the limit, the web devices not seen for the longest give way.
    while count >= MAX_DEVICES_PER_USER && kind == "web" {
        let gone = sqlx::query("DELETE FROM devices WHERE user_id = ? AND kind = 'web' ORDER BY last_seen_at ASC LIMIT 1").bind(user_id).execute(pool).await?;
        if gone.rows_affected() == 0 {
            break;
        }
        count -= 1;
    }
    if count >= MAX_DEVICES_PER_USER {
        return Err(ApiError::conflict("device_limit", format!("at most {MAX_DEVICES_PER_USER} devices per account; unbind one first")));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let allow_remote = kind == "client";
    let r = sqlx::query(
        "INSERT INTO devices (id, user_id, client_key, name, platform, app_version, kind, allow_remote, created_at, last_seen_at, last_ip, public_key) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(&info.client_key)
    .bind(&name)
    .bind(&platform)
    .bind(&version)
    .bind(kind)
    .bind(allow_remote)
    .bind(now)
    .bind(now)
    .bind(ip)
    .bind(public_key)
    .execute(pool)
    .await;
    match r {
        Ok(_) => device_by_id(pool, user_id, &id).await?.ok_or_else(ApiError::internal),
        // two sign-ins of the same new device raced; the other one won
        Err(e) if is_duplicate(&e) => {
            let d: DeviceRow = sqlx::query_as("SELECT * FROM devices WHERE user_id = ? AND client_key = ?")
                .bind(user_id)
                .bind(&info.client_key)
                .fetch_one(pool)
                .await?;
            Ok(d)
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn device_by_id(pool: &MySqlPool, user_id: u64, id: &str) -> Result<Option<DeviceRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM devices WHERE user_id = ? AND id = ?").bind(user_id).bind(id).fetch_optional(pool).await
}

pub async fn devices_of(pool: &MySqlPool, user_id: u64) -> Result<Vec<DeviceRow>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM devices WHERE user_id = ? ORDER BY created_at, id").bind(user_id).fetch_all(pool).await
}

pub async fn touch_device(pool: &MySqlPool, id: &str) {
    let _ = sqlx::query("UPDATE devices SET last_seen_at = ? WHERE id = ?").bind(now()).bind(id).execute(pool).await;
}

// ------------------------------------------------------------- sessions

pub struct SessionRow {
    pub id: u64,
    pub user_id: u64,
    pub device_id: Option<String>,
    pub expires_at: NaiveDateTime,
    pub role: String,
    pub disabled: bool,
}

pub async fn insert_session(pool: &MySqlPool, token_hash: &[u8], user_id: u64, device_id: Option<&str>, expires_at: NaiveDateTime) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO sessions (token_hash, user_id, device_id, created_at, expires_at) VALUES (?, ?, ?, ?, ?)")
        .bind(token_hash)
        .bind(user_id)
        .bind(device_id)
        .bind(now())
        .bind(expires_at)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn session_by_hash(pool: &MySqlPool, token_hash: &[u8]) -> Result<Option<SessionRow>, sqlx::Error> {
    let row: Option<(u64, u64, Option<String>, NaiveDateTime, String, bool)> = sqlx::query_as(
        "SELECT s.id, s.user_id, s.device_id, s.expires_at, u.role, u.disabled FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, user_id, device_id, expires_at, role, disabled)| SessionRow { id, user_id, device_id, expires_at, role, disabled }))
}

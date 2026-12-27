// Only notification categories are queued. Clients fetch details after login.
use crate::{
    auth::Auth,
    error::{ApiError, ApiResult},
    state::AppState,
    util::sha256,
};
use axum::{extract::State, Json};
use serde_json::{json, Value};

#[derive(serde::Deserialize)]
pub struct Registration {
    installation: Option<String>,
    provider: String,
    token: String,
}
pub async fn register(
    State(st): State<AppState>,
    Auth(ctx): Auth,
    Json(r): Json<Registration>,
) -> ApiResult<Json<Value>> {
    if ctx.device_id.is_none() {
        return Err(ApiError::unauthorized());
    }
    if r.token.is_empty() {
        sqlx::query("DELETE FROM mobile_push WHERE session_id=?")
            .bind(ctx.session_id)
            .execute(&st.db)
            .await?;
        return Ok(Json(json!({"registered":false})));
    }
    if r.installation
        .as_deref()
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return Err(ApiError::bad("安装标识无效"));
    }
    let good = match r.provider.as_str() {
        "apns" | "apns_dev" => {
            (32..=512).contains(&r.token.len())
                && r.token.len() % 2 == 0
                && r.token.bytes().all(|c| c.is_ascii_hexdigit())
        }
        "emas" => {
            (8..=128).contains(&r.token.len())
                && r.token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        }
        "fcm" => {
            (32..=4096).contains(&r.token.len()) && r.token.bytes().all(|c| c.is_ascii_graphic())
        }
        _ => false,
    };
    if !good {
        return Err(ApiError::bad("推送设备令牌格式错误"));
    }
    let hash = sha256(&r.token);
    for attempt in 0..4 {
        match save_registration(&st.db, ctx.session_id, &hash, &r).await {
            Ok(()) => break,
            Err(sqlx::Error::Database(e))
                if attempt < 3
                    && (e.code().as_deref() == Some("40001") || e.is_unique_violation()) =>
            {
                tokio::time::sleep(Duration::from_millis(10 * (attempt + 1))).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let enabled = st
        .push_enabled
        .get()
        .is_some_and(|providers| providers.contains(&r.provider));
    Ok(Json(json!({"registered":true,"enabled":enabled})))
}

// Lock the session first, matching the outbox writer. Keep pending messages on idempotent registration.
async fn save_registration(
    db: &MySqlPool,
    sid: u64,
    hash: &[u8],
    r: &Registration,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT id FROM sessions WHERE id=? FOR UPDATE")
        .bind(sid)
        .fetch_one(&mut *tx)
        .await?;
    let installation = r.installation.as_deref().map(sha256);
    if let Some(key) = &installation {
        sqlx::query("DELETE FROM mobile_push WHERE installation=? AND session_id<>?")
            .bind(key)
            .bind(sid)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM mobile_push WHERE token_hash=? AND session_id<>?")
        .bind(hash)
        .bind(sid)
        .execute(&mut *tx)
        .await?;
    let current: Option<(Vec<u8>, String)> =
        sqlx::query_as("SELECT token_hash,provider FROM mobile_push WHERE session_id=? FOR UPDATE")
            .bind(sid)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((old, provider)) = current {
        // Keep this account's queued events. Invalidate any previously leased request.
        if old != hash || provider != r.provider {
            sqlx::query(
                "UPDATE mobile_outbox SET attempts=attempts+1,available=? WHERE session_id=?",
            )
            .bind(now())
            .bind(sid)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE mobile_push SET token_hash=?,provider=?,token=?,installation=COALESCE(?,installation) WHERE session_id=?").bind(hash).bind(&r.provider).bind(&r.token).bind(installation).bind(sid).execute(&mut *tx).await?;
    } else {
        sqlx::query("INSERT INTO mobile_push(session_id,token_hash,provider,token,installation) VALUES(?,?,?,?,?)").bind(sid).bind(hash).bind(&r.provider).bind(&r.token).bind(installation).execute(&mut *tx).await?;
    }
    tx.commit().await
}

mod emas;
mod provider;
use crate::util::now;
use chrono::Duration as Span;
use sqlx::MySqlPool;
use std::time::Duration;

#[derive(sqlx::FromRow)]
struct Job {
    id: u64,
    session_id: u64,
    token: String,
    kind: String,
    attempts: i32,
    expires: chrono::NaiveDateTime,
}
#[derive(PartialEq, Debug)]
enum Outcome {
    Delivered,
    Invalid,
    Rejected,
    Retry(u64),
}

async fn claim(db: &MySqlPool, provider: &str) -> sqlx::Result<Option<Job>> {
    let mut tx = db.begin().await?;
    let at = now();
    let job:Option<Job>=sqlx::query_as(
 "SELECT q.id,q.session_id,p.token,q.kind,q.attempts,q.expires
 FROM mobile_outbox q JOIN mobile_push p ON p.session_id=q.session_id JOIN sessions s ON s.id=p.session_id
 WHERE p.provider=? AND q.available<=? AND q.expires>? AND s.expires_at>?
 ORDER BY q.available,q.id LIMIT 1 FOR UPDATE SKIP LOCKED")
 .bind(provider).bind(at).bind(at).bind(at).fetch_optional(&mut *tx).await?;
    if let Some(j) = &job {
        // A crashed worker releases its job after both HTTP timeouts have elapsed.
        sqlx::query("UPDATE mobile_outbox SET attempts=attempts+1,available=? WHERE id=?")
            .bind(at + Span::seconds(60))
            .bind(j.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(job)
}
async fn finish(db: &MySqlPool, job: &Job, result: Outcome) -> sqlx::Result<()> {
    match result {
        Outcome::Invalid => {
            sqlx::query("DELETE FROM mobile_push WHERE session_id=? AND token_hash=?")
                .bind(job.session_id)
                .bind(sha256(&job.token))
                .execute(db)
                .await?;
        }
        Outcome::Delivered | Outcome::Rejected => {
            sqlx::query("DELETE FROM mobile_outbox WHERE id=? AND attempts=?")
                .bind(job.id)
                .bind(job.attempts + 1)
                .execute(db)
                .await?;
        }
        Outcome::Retry(wait) => {
            let delay = (10u64 << job.attempts.clamp(0, 5)).max(wait).min(900);
            let jitter = crate::util::random_bytes::<1>()[0] as u64 % 6;
            sqlx::query("UPDATE mobile_outbox SET available=? WHERE id=? AND attempts=?")
                .bind(now() + Span::seconds((delay + jitter) as i64))
                .bind(job.id)
                .bind(job.attempts + 1)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

pub fn start(st: &AppState) {
    let mut enabled = vec![];
    for (name, setting) in [
        ("apns", "V9P_APNS_KEY_FILE"),
        ("fcm", "V9P_FCM_SERVICE_FILE"),
        ("emas", "V9P_EMAS_SECRET_FILE"),
    ] {
        if std::env::var_os(setting).is_none() {
            continue;
        }
        let Ok(mut sender) = provider::Provider::load(name) else {
            tracing::warn!(name, "push disabled: check credentials and environment");
            continue;
        };
        let name = if name == "apns" && std::env::var("V9P_APNS_ENV").as_deref() == Ok("sandbox") {
            "apns_dev"
        } else {
            name
        };
        enabled.push(name.to_owned());
        let db = st.db.clone();
        tokio::spawn(async move {
            loop {
                match claim(&db, name).await {
                    Ok(Some(job)) => {
                        let outcome = sender.send(&db, &job).await.unwrap_or(Outcome::Retry(0));
                        if outcome != Outcome::Delivered {
                            tracing::warn!(name, id = job.id, ?outcome, "push delivery");
                        }
                        if finish(&db, &job, outcome).await.is_err() {
                            tracing::warn!(name, "push acknowledgement failed")
                        }
                        continue;
                    }
                    Ok(None) => (),
                    Err(_) => tracing::warn!(name, "push queue unavailable"),
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }
    tracing::info!(?enabled, "mobile push providers");
    let _ = st.push_enabled.set(enabled);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn queue_lease_retry_revoke_and_logout() {
        let Ok(url) = std::env::var("V9P_TEST_DATABASE_URL") else {
            return;
        };
        let db = MySqlPool::connect(&url).await.unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let provider = format!(
            "t{:010x}",
            u64::from_le_bytes(crate::util::random_bytes()) & 0xffffffffff
        );
        let uid = sqlx::query("INSERT INTO users(display_name,created_at) VALUES('push test',?)")
            .bind(now())
            .execute(&db)
            .await
            .unwrap()
            .last_insert_id();
        let sid = sqlx::query(
            "INSERT INTO sessions(user_id,token_hash,created_at,expires_at) VALUES(?,?,?,?)",
        )
        .bind(uid)
        .bind(sha256(&provider))
        .bind(now())
        .bind(now() + Span::hours(1))
        .execute(&db)
        .await
        .unwrap()
        .last_insert_id();
        let register = || async {
            sqlx::query(
                "INSERT INTO mobile_push(session_id,token_hash,provider,token) VALUES(?,?,?,?)",
            )
            .bind(sid)
            .bind(sha256(&provider))
            .bind(&provider)
            .bind(&provider)
            .execute(&db)
            .await
            .unwrap();
        };
        let enqueue = || async {
            sqlx::query(
                "INSERT INTO mobile_outbox(session_id,kind,available,expires) VALUES(?,'join',?,?)",
            )
            .bind(sid)
            .bind(now() - Span::seconds(1))
            .bind(now() + Span::minutes(15))
            .execute(&db)
            .await
            .unwrap();
        };
        register().await;
        enqueue().await;
        let (a, b) = tokio::join!(claim(&db, &provider), claim(&db, &provider));
        let mut jobs: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
        assert_eq!(jobs.len(), 1);
        let job = jobs.pop().unwrap();
        finish(&db, &job, Outcome::Retry(120)).await.unwrap();
        assert!(claim(&db, &provider).await.unwrap().is_none());
        let due: chrono::NaiveDateTime =
            sqlx::query_scalar("SELECT available FROM mobile_outbox WHERE id=?")
                .bind(job.id)
                .fetch_one(&db)
                .await
                .unwrap();
        assert!(due > now() + Span::seconds(115));
        sqlx::query("UPDATE mobile_outbox SET available=? WHERE id=?")
            .bind(now() - Span::seconds(1))
            .bind(job.id)
            .execute(&db)
            .await
            .unwrap();
        let retry = claim(&db, &provider).await.unwrap().unwrap();
        assert_eq!(retry.attempts, 1);
        finish(&db, &retry, Outcome::Delivered).await.unwrap();
        let count = || async {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mobile_outbox WHERE session_id=?")
                .bind(sid)
                .fetch_one(&db)
                .await
                .unwrap()
        };
        assert_eq!(count().await, 0);
        enqueue().await;
        enqueue().await;
        let bad = claim(&db, &provider).await.unwrap().unwrap();
        finish(&db, &bad, Outcome::Invalid).await.unwrap();
        assert_eq!(count().await, 0);
        register().await;
        enqueue().await;
        sqlx::query("DELETE FROM sessions WHERE id=?")
            .bind(sid)
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(count().await, 0);
        sqlx::query("DELETE FROM users WHERE id=?")
            .bind(uid)
            .execute(&db)
            .await
            .unwrap();
    }
}

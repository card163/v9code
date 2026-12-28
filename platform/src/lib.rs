pub mod auth;
pub mod config;
pub mod cos;
pub mod db;
pub mod error;
pub mod hub;
pub mod oauth;
pub mod ratelimit;
pub mod routes;
pub mod push;
pub mod relay;
pub mod sms;
pub mod state;
pub mod stun;
pub mod util;
pub mod web;
pub mod ws;

use sqlx::mysql::MySqlPoolOptions;

pub use config::Config;
pub use state::AppState;

/// Connects to MySQL, applies the migrations and builds the shared state.
pub async fn build_state(cfg: Config) -> Result<AppState, String> {
    let pool = MySqlPoolOptions::new()
        .max_connections(20)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(&cfg.database_url)
        .await
        .map_err(|e| format!("cannot connect to MySQL: {e}"))?;
    sqlx::migrate!("./migrations").run(&pool).await.map_err(|e| format!("migration failed: {e}"))?;
    AppState::new(cfg, pool)
}

/// Housekeeping that must not pile up: expired sign-in attempts and sessions.
pub async fn cleanup(st: &AppState) {
    use chrono::Duration;
    let _ = sqlx::query("DELETE FROM mobile_outbox WHERE expires <= ?").bind(util::now()).execute(&st.db).await;
    let _ = sqlx::query("DELETE FROM team_requests WHERE created_at < ?").bind(util::now()-Duration::days(1)).execute(&st.db).await;
    let cutoff = util::now() - Duration::hours(1);
    let _ = sqlx::query("DELETE FROM oauth_logins WHERE created_at < ?").bind(cutoff).execute(&st.db).await;
    let _ = sqlx::query("DELETE FROM sessions WHERE expires_at < ?").bind(util::now()).execute(&st.db).await;
    let _ = sqlx::query("DELETE FROM phone_codes WHERE created_at < ?").bind(cutoff - Duration::hours(23)).execute(&st.db).await;
    // relays left open by a crash never get an end time
    let _ = sqlx::query("UPDATE tunnels SET ended_at = created_at, end_reason = 'server-restart' WHERE ended_at IS NULL AND created_at < ?")
        .bind(util::now() - Duration::days(1))
        .execute(&st.db)
        .await;
}

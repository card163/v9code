pub mod auth;
pub mod devices;
pub mod identities;
pub mod phone;
pub mod tunnels;

use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
    Router,
};

use crate::{state::AppState, web, ws};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(web::index))
        .route("/app.js", get(web::app_js))
        .route("/brand/{name}", get(web::brand))
        .route("/favicon.ico", get(web::favicon))
        .route("/healthz", get(web::healthz))
        .route("/api/auth/providers", get(auth::providers))
        .route("/api/auth/register", post(auth::register))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/phone/send", post(phone::send))
        .route("/api/auth/phone/verify", post(phone::verify))
        .route("/api/me/identities/poll", post(identities::poll))
        .route("/api/me/identities/{provider}/start", post(identities::start))
        .route("/api/me/identities/{provider}", delete(identities::unbind))
        .route("/api/me/phone/send", post(phone::bind_send))
        .route("/api/me/phone/verify", post(phone::bind_verify))
        .route("/api/me/phone", delete(phone::unbind))
        .route("/api/auth/oauth/start", post(auth::oauth_start))
        .route("/api/auth/oauth/poll", post(auth::oauth_poll))
        .route("/auth/{provider}/callback", get(auth::oauth_callback))
        .route("/api/me", get(devices::me))
        .route("/api/devices", get(devices::list))
        .route("/api/devices/{id}", patch(devices::patch).delete(devices::unbind))
        .route("/api/stun", get(tunnels::stun))
        .route("/api/tunnels", get(tunnels::list).post(tunnels::create))
        .route("/api/tunnels/{id}", delete(tunnels::close))
        .route("/api/tunnels/{id}/reject", post(tunnels::reject))
        .route("/ws/device", get(ws::device))
        .route("/ws/tunnel/{id}", get(ws::tunnel))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

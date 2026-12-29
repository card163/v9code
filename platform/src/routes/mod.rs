mod admin;
mod mobile;
mod teams;
mod messages;
pub mod auth;
mod gravatar;
mod profile;
pub mod devices;
pub mod identities;
pub mod phone;
pub mod tunnels;

use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post, put},
    Router,
};

use crate::{state::AppState, web, ws};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/mobile/pair", post(mobile::issue))
        .route("/api/mobile/cancel", post(mobile::cancel))
        .route("/api/mobile/scan", post(mobile::scan))
        .route("/api/mobile/decision", post(mobile::decision))
        .route("/api/mobile/push", post(crate::push::register))
        .route("/api/mobile/login", post(mobile::redeem))
        .route("/api/teams", get(teams::list).post(teams::change))
        .route("/api/dm/devices", get(messages::directory))
        .route("/api/dm/online", post(messages::online))
        .route("/api/dm/signal", post(messages::signal))
        .route("/api/dm/mailbox", get(messages::mailbox_get).post(messages::mailbox_put).layer(DefaultBodyLimit::max(34 * 1024 * 1024)))
        .route("/api/dm/mailbox/ack", post(messages::mailbox_ack))
        .route("/", get(web::index))
        .route("/app.js", get(web::app_js))
        .route("/admin", get(web::admin))
        .route("/admin.js", get(web::admin_js))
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
        .route("/api/me/gravatar", get(gravatar::get).put(gravatar::put))
        .route("/api/me", get(devices::me).patch(profile::patch_me))
        .route("/api/me/avatar", put(profile::put_avatar).delete(profile::reset_avatar).layer(DefaultBodyLimit::max(256 * 1024)))
        .route("/api/presets", get(admin::presets_for_user))
        .route("/api/admin/users", get(admin::users))
        .route("/api/admin/users/{id}", patch(admin::patch_user))
        .route("/api/admin/presets", get(admin::presets).post(admin::create_preset))
        .route("/api/admin/presets/{id}", patch(admin::patch_preset).delete(admin::delete_preset))
        .route("/api/devices", get(devices::list))
        .route("/api/devices/{id}", patch(devices::patch).delete(devices::unbind))
        .route("/api/stun", get(tunnels::stun))
        .route("/api/tunnels", get(tunnels::list).post(tunnels::create))
        .route("/api/tunnels/{id}", delete(tunnels::close))
        .route("/api/tunnels/{id}/reject", post(tunnels::reject))
        .route("/ws/preset/{id}", get(crate::relay::preset))
        .route("/ws/preset/{id}/", get(crate::relay::preset))
        .route("/ws/device", get(ws::device))
        .route("/ws/tunnel/{id}", get(ws::tunnel))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

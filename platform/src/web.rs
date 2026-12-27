//! A small management page: sign in, see and unbind devices. It talks to the same JSON API as the app.

use axum::{
    extract::State,
    http::{header, HeaderValue},
    response::{Html, IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::state::AppState;

const INDEX: &str = include_str!("../static/index.html");
const APP_JS: &str = include_str!("../static/app.js");
const ADMIN: &str = include_str!("../static/admin.html");
const ADMIN_JS: &str = include_str!("../static/admin.js");
const GITHUB_SVG: &str = include_str!("../static/brand/github.svg");
const GOOGLE_SVG: &str = include_str!("../static/brand/google.svg");
const MAIL_SVG: &str = include_str!("../static/brand/mail.svg");

pub async fn index(State(st): State<AppState>) -> Response {
    page(INDEX, &st)
}

/// The administration page. Anyone can load it; it asks the platform, which answers administrators only.
pub async fn admin(State(st): State<AppState>) -> Response {
    page(ADMIN, &st)
}

fn page(html: &'static str, st: &AppState) -> Response {
    let mut r = Html(html).into_response();
    let h = r.headers_mut();
    // the page keeps a WebSocket to the platform (it shows as online and hears of changes); 'self' does not cover ws:// in every browser
    let socket = st.cfg.public_url.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let policy = format!("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self' {socket}; img-src 'self' https: data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
    if let Ok(value) = HeaderValue::from_str(&policy) {
        h.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

pub async fn app_js() -> Response {
    script(APP_JS)
}

pub async fn admin_js() -> Response {
    script(ADMIN_JS)
}

fn script(js: &'static str) -> Response {
    let mut r = ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], js).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

pub async fn favicon() -> axum::http::StatusCode {
    axum::http::StatusCode::NO_CONTENT
}

pub async fn healthz(State(st): State<AppState>) -> Json<serde_json::Value> {
    let db = sqlx::query("SELECT 1").execute(&st.db).await.is_ok();
    Json(json!({ "ok": db, "service": "v9-platform", "version": env!("CARGO_PKG_VERSION") }))
}

/// The marks of GitHub and Google, for the sign-in and binding buttons.
pub async fn brand(axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    let svg = match name.as_str() {
        "github.svg" => GITHUB_SVG,
        "google.svg" => GOOGLE_SVG,
        "mail.svg" => MAIL_SVG,
        _ => return axum::http::StatusCode::NOT_FOUND.into_response(),
    };
    let mut r = ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=86400"));
    r
}

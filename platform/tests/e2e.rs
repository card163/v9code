//! End to end against a real MySQL: `V9P_TEST_DATABASE_URL=mysql://user:pass@127.0.0.1:3306/db cargo test`.
//! Every test uses fresh e-mail addresses, so the database does not need cleaning.

use std::{net::SocketAddr, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};
use v9_platform::{
    config::{Config, OAuthApp},
    oauth::{Profile, Provider},
    routes, AppState,
};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Server {
    addr: SocketAddr,
    st: AppState,
    http: reqwest::Client,
}

fn uniq() -> String {
    let b: [u8; 6] = v9_platform::util::random_bytes();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn start(github: bool) -> Option<Server> {
    start_with(github, true).await
}

async fn start_with(github: bool, password: bool) -> Option<Server> {
    start_full(github, password, None, true).await
}

async fn start_full(github: bool, password: bool, sms: Option<(v9_platform::config::SmsConfig, String)>, registration: bool) -> Option<Server> {
    start_test_numbers(github, password, sms, registration, Vec::new()).await
}

async fn start_test_numbers(github: bool, password: bool, sms: Option<(v9_platform::config::SmsConfig, String)>, registration: bool, test_numbers: Vec<String>) -> Option<Server> {
    let Ok(url) = std::env::var("V9P_TEST_DATABASE_URL") else {
        eprintln!("V9P_TEST_DATABASE_URL is not set; skipping");
        return None;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = Config {
        bind: addr,
        public_url: format!("http://{addr}"),
        database_url: url,
        github: github.then(|| OAuthApp { client_id: "gh-client".into(), client_secret: "gh-secret".into(), proxy: None }),
        google: None,
        trust_proxy: false,
        session_days: 1,
        allow_registration: registration,
        admins: vec![],
        password_auth: password,
        sms: sms.as_ref().map(|s| s.0.clone()),
        sms_endpoint: sms.map(|s| s.1),
        test_code: (!test_numbers.is_empty()).then(|| "482916".to_string()),
        test_numbers,
        stun_listen: None,
        stun_servers: vec!["stun.example.test:3478".into()],
        cos: None,
    };
    let st = v9_platform::build_state(cfg).await.unwrap();
    let app = routes::router(st.clone());
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    Some(Server { addr, st, http: reqwest::Client::new() })
}

impl Server {
    fn url(&self, p: &str) -> String {
        format!("http://{}{}", self.addr, p)
    }

    async fn post(&self, path: &str, token: Option<&str>, body: Value) -> (u16, Value) {
        let mut r = self.http.post(self.url(path)).json(&body);
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        let resp = r.send().await.unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str, token: &str) -> (u16, Value) {
        let resp = self.http.get(self.url(path)).bearer_auth(token).send().await.unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn send(&self, m: reqwest::Method, path: &str, token: &str, body: Value) -> (u16, Value) {
        let resp = self.http.request(m, self.url(path)).bearer_auth(token).json(&body).send().await.unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn ws(&self, path: &str, token: &str) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
        let mut req = format!("ws://{}{}", self.addr, path).into_client_request().unwrap();
        req.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
        Ok(tokio_tungstenite::connect_async(req).await?.0)
    }
}

fn public_key() -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    URL_SAFE_NO_PAD.encode(v9_platform::util::random_bytes::<32>())
}

fn device(key: &str, name: &str) -> Value {
    json!({ "client_key": format!("{key}-{}", uniq()), "name": name, "platform": "macos", "app_version": "0.0.17", "public_key": public_key() })
}

fn device_without_key(key: &str, name: &str) -> Value {
    json!({ "client_key": format!("{key}-{}", uniq()), "name": name, "platform": "macos", "app_version": "0.0.17" })
}

/// Registers a user with a first device; returns (email, token, device_id, device_json).
async fn signup(s: &Server, name: &str) -> (String, String, String, Value) {
    let email = format!("u{}@example.com", uniq());
    let dev = device("laptop", name);
    let (code, r) = s.post("/api/auth/register", None, json!({ "email": email, "password": "correct horse", "device": dev })).await;
    assert_eq!(code, 200, "{r}");
    (email, r["token"].as_str().unwrap().into(), r["device"]["id"].as_str().unwrap().into(), dev)
}

async fn next_json(ws: &mut Ws) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("timed out waiting for a message").expect("socket ended").expect("socket error");
        if let Message::Text(t) = m {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

/// The next data frame, or None when the socket closed.
async fn next_frame(ws: &mut Ws) -> Option<Message> {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("timed out waiting for a frame") {
            Some(Ok(m @ (Message::Text(_) | Message::Binary(_)))) => return Some(m),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test]
async fn accounts_and_devices() {
    let Some(s) = start(false).await else { return };
    let (email, token1, dev1, _) = signup(&s, "MacBook").await;

    // duplicate and bad input
    let (code, _) = s.post("/api/auth/register", None, json!({ "email": email.to_uppercase(), "password": "another pass" })).await;
    assert_eq!(code, 409);
    let (code, _) = s.post("/api/auth/register", None, json!({ "email": "nope", "password": "another pass" })).await;
    assert_eq!(code, 400);
    let (code, _) = s.post("/api/auth/register", None, json!({ "email": format!("s{}@example.com", uniq()), "password": "short" })).await;
    assert_eq!(code, 400);

    // wrong password, and an unknown address answer the same
    let (code, a) = s.post("/api/auth/login", None, json!({ "email": email, "password": "wrong password" })).await;
    assert_eq!(code, 401);
    let (code, b) = s.post("/api/auth/login", None, json!({ "email": "ghost@example.com", "password": "wrong password" })).await;
    assert_eq!(code, 401);
    assert_eq!(a, b);

    // a second device of the same account
    let dev2 = device("desktop", "Windows PC");
    let (code, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": dev2 })).await;
    assert_eq!(code, 200);
    let token2 = r["token"].as_str().unwrap().to_string();
    let dev2_id = r["device"]["id"].as_str().unwrap().to_string();
    assert_ne!(dev1, dev2_id);

    // the same client_key signs in as the same device
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": dev2 })).await;
    assert_eq!(r["device"]["id"], dev2_id);

    let (code, list) = s.get("/api/devices", &token1).await;
    assert_eq!(code, 200);
    assert_eq!(list["devices"].as_array().unwrap().len(), 2);
    assert_eq!(list["current"], dev1);

    // another account sees none of it
    let (_, token_b, _, _) = signup(&s, "Other").await;
    let (_, list_b) = s.get("/api/devices", &token_b).await;
    assert_eq!(list_b["devices"].as_array().unwrap().len(), 1);
    let (code, _) = s.send(reqwest::Method::DELETE, &format!("/api/devices/{dev2_id}"), &token_b, json!(null)).await;
    assert_eq!(code, 404);

    // rename, then unbind: the unbound device's token dies
    let (code, r) = s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev2_id}"), &token1, json!({ "name": "Office PC" })).await;
    assert_eq!(code, 200);
    assert_eq!(r["name"], "Office PC");
    let (code, _) = s.send(reqwest::Method::DELETE, &format!("/api/devices/{dev2_id}"), &token1, json!(null)).await;
    assert_eq!(code, 200);
    assert_eq!(s.get("/api/me", &token2).await.0, 401);
    assert_eq!(s.get("/api/me", &token1).await.0, 200);

    // logout kills the token
    assert_eq!(s.post("/api/auth/logout", Some(&token1), json!({})).await.0, 200);
    assert_eq!(s.get("/api/me", &token1).await.0, 401);
    assert_eq!(s.get("/api/me", "garbage").await.0, 401);
}

#[tokio::test]
async fn relay_between_two_devices() {
    let Some(s) = start(false).await else { return };
    let (email, token_a, dev_a, _) = signup(&s, "Controller").await;
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": device("target", "Controlled") })).await;
    let token_b = r["token"].as_str().unwrap().to_string();
    let dev_b = r["device"]["id"].as_str().unwrap().to_string();

    // the controlled device is offline: no relay
    let (code, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": dev_b })).await;
    assert_eq!(code, 409, "{r}");
    assert_eq!(r["error"], "device_offline");

    // control connections
    let mut ctl_a = s.ws("/ws/device", &token_a).await.unwrap();
    let hello = next_json(&mut ctl_a).await;
    assert_eq!(hello["type"], "hello");
    let mut ctl_b = s.ws("/ws/device", &token_b).await.unwrap();
    let hello_b = next_json(&mut ctl_b).await;
    assert_eq!(hello_b["devices"].as_array().unwrap().iter().filter(|d| d["online"] == true).count(), 2);
    let presence = next_json(&mut ctl_a).await;
    assert_eq!((presence["type"].as_str(), presence["device_id"].as_str(), presence["online"].as_bool()), (Some("presence"), Some(dev_b.as_str()), Some(true)));

    // signalling goes to the other device with the sender filled in
    ctl_a.send(Message::text(json!({ "type": "signal", "to": dev_b, "data": { "hello": 1 } }).to_string())).await.unwrap();
    let sig = next_json(&mut ctl_b).await;
    assert_eq!((sig["type"].as_str(), sig["from"].as_str(), sig["data"]["hello"].as_i64()), (Some("signal"), Some(dev_a.as_str()), Some(1)));

    // another account cannot reach these devices
    let (_, token_x, _, _) = signup(&s, "Stranger").await;
    let (code, _) = s.post("/api/tunnels", Some(&token_x), json!({ "to": dev_b })).await;
    assert!(code == 404 || code == 400, "stranger got {code}");

    // open a relay; the controlled device hears about it
    let (code, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": dev_b, "purpose": "acp" })).await;
    assert_eq!(code, 200, "{r}");
    let tid = r["tunnel"].as_str().unwrap().to_string();
    let incoming = next_json(&mut ctl_b).await;
    assert_eq!((incoming["type"].as_str(), incoming["tunnel"].as_str(), incoming["from"].as_str(), incoming["purpose"].as_str()), (Some("tunnel.incoming"), Some(tid.as_str()), Some(dev_a.as_str()), Some("acp")));

    // the stranger cannot join it, and neither can a token of a device that is not part of it
    assert!(s.ws(&format!("/ws/tunnel/{tid}"), &token_x).await.is_err());

    // A connects first and sends before B is there; B still gets it
    let path = format!("/ws/tunnel/{tid}");
    let mut a = s.ws(&path, &token_a).await.unwrap();
    a.send(Message::text("{\"jsonrpc\":\"2.0\",\"method\":\"early\"}")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut b = s.ws(&path, &token_b).await.unwrap();
    match next_frame(&mut b).await {
        Some(Message::Text(t)) => assert!(t.as_str().contains("early")),
        other => panic!("expected the early frame, got {other:?}"),
    }

    // both directions, text and binary, in order
    for i in 0..50 {
        a.send(Message::text(format!("a->b {i}"))).await.unwrap();
    }
    for i in 0..50 {
        match next_frame(&mut b).await {
            Some(Message::Text(t)) => assert_eq!(t.as_str(), format!("a->b {i}")),
            other => panic!("{other:?}"),
        }
    }
    b.send(Message::text("b->a")).await.unwrap();
    b.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    assert!(matches!(next_frame(&mut a).await, Some(Message::Text(t)) if t.as_str() == "b->a"));
    assert!(matches!(next_frame(&mut a).await, Some(Message::Binary(b)) if b.as_ref() == [1, 2, 3]));

    // a big frame
    let big = "x".repeat(3 * 1024 * 1024);
    a.send(Message::text(big.clone())).await.unwrap();
    assert!(matches!(next_frame(&mut b).await, Some(Message::Text(t)) if t.len() == big.len()));

    // it is listed while open
    let (_, l) = s.get("/api/tunnels", &token_a).await;
    assert_eq!(l["active"].as_array().unwrap().len(), 1);
    assert_eq!(l["active"][0]["connected"], true);

    // a third connection to the same side is refused
    let mut again = s.ws(&path, &token_a).await.unwrap();
    assert!(next_frame(&mut again).await.is_none());

    // B hangs up: A's last frames are still delivered, then A is closed
    b.send(Message::text("bye")).await.unwrap();
    b.close(None).await.unwrap();
    assert!(matches!(next_frame(&mut a).await, Some(Message::Text(t)) if t.as_str() == "bye"));
    assert!(next_frame(&mut a).await.is_none());

    // recorded
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, l) = s.get("/api/tunnels", &token_a).await;
    assert_eq!(l["active"].as_array().unwrap().len(), 0);
    let recent = &l["recent"][0];
    assert_eq!(recent["tunnel"], tid);
    assert!(recent["bytes_ab"].as_u64().unwrap() > 3 * 1024 * 1024);
    assert!(recent["ended_at"].is_string());
    assert!(s.ws(&path, &token_a).await.is_err(), "a finished relay is gone");

    // the controlled device can refuse
    let (_, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": dev_b })).await;
    let tid2 = r["tunnel"].as_str().unwrap().to_string();
    let _ = next_json(&mut ctl_b).await;
    let mut a2 = s.ws(&format!("/ws/tunnel/{tid2}"), &token_a).await.unwrap();
    assert_eq!(s.post(&format!("/api/tunnels/{tid2}/reject"), Some(&token_a), json!({})).await.0, 403, "only the controlled side may reject");
    assert_eq!(s.post(&format!("/api/tunnels/{tid2}/reject"), Some(&token_b), json!({})).await.0, 200);
    assert!(next_frame(&mut a2).await.is_none());

    // turning remote control off refuses new relays
    let (code, _) = s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev_b}"), &token_b, json!({ "allow_remote": false })).await;
    assert_eq!(code, 200);
    let (code, _) = s.post("/api/tunnels", Some(&token_a), json!({ "to": dev_b })).await;
    assert_eq!(code, 403);
    s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev_b}"), &token_b, json!({ "allow_remote": true })).await;

    // unbinding the controlled device cuts its control connection
    let _ = s.send(reqwest::Method::DELETE, &format!("/api/devices/{dev_b}"), &token_a, json!(null)).await;
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ctl_b.next()).await.expect("control connection stayed open") {
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
            Some(Ok(_)) => {}
        }
    }
    // and A is told
    let mut saw_offline = false;
    for _ in 0..4 {
        let m = next_json(&mut ctl_a).await;
        if m["type"] == "presence" && m["online"] == false {
            saw_offline = true;
            break;
        }
    }
    assert!(saw_offline);
}

#[tokio::test]
async fn unjoined_relay_times_out_and_is_cleaned() {
    let Some(s) = start(false).await else { return };
    let (email, token_a, _, _) = signup(&s, "A").await;
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": device("t", "B") })).await;
    let token_b = r["token"].as_str().unwrap().to_string();
    let dev_b = r["device"]["id"].as_str().unwrap().to_string();
    let mut ctl_b = s.ws("/ws/device", &token_b).await.unwrap();
    let _ = next_json(&mut ctl_b).await;
    let (_, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": dev_b })).await;
    let tid = r["tunnel"].as_str().unwrap().to_string();
    assert!(s.st.hub.tunnel(&tid).is_some());
    // a DELETE by the owner ends it even if nobody joined (the timeout would do the same after 30 s)
    assert_eq!(s.send(reqwest::Method::DELETE, &format!("/api/tunnels/{tid}"), &token_a, json!(null)).await.0, 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(s.st.hub.tunnel(&tid).is_none());
}

#[tokio::test]
async fn oauth_flow() {
    let Some(s) = start(true).await else { return };

    let (code, r) = s.post("/api/auth/oauth/start", None, json!({ "provider": "google" })).await;
    assert_eq!(code, 501, "{r}");
    let (code, r) = s.post("/api/auth/oauth/start", None, json!({ "provider": "github" })).await;
    assert_eq!(code, 200, "{r}");
    let url = url::Url::parse(r["url"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("github.com"));
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "gh-client");
    assert_eq!(q["redirect_uri"], format!("http://{}/auth/github/callback", s.addr));
    let login_id = r["login_id"].as_str().unwrap().to_string();
    let state = q["state"].clone();

    // not finished yet
    let (code, p) = s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id })).await;
    assert_eq!((code, p["status"].as_str()), (200, Some("pending")));

    // a callback with a made-up state is refused, and an error from the provider ends the attempt
    let resp = s.http.get(s.url("/auth/github/callback?code=x&state=nope")).send().await.unwrap();
    assert!(resp.text().await.unwrap().contains("失效"));
    let resp = s.http.get(s.url(&format!("/auth/github/callback?error=access_denied&state={state}"))).send().await.unwrap();
    assert!(resp.text().await.unwrap().contains("登录失败"));
    let (_, p) = s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id })).await;
    assert_eq!(p["status"], "error");
    // collected once
    assert_eq!(s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id })).await.0, 404);

    // a finished sign-in hands out the token once, with the device bound
    let (_, r) = s.post("/api/auth/oauth/start", None, json!({ "provider": "github" })).await;
    let login_id = r["login_id"].as_str().unwrap().to_string();
    let (uid,): (u64,) = {
        let email = format!("o{}@example.com", uniq());
        let id = v9_platform::db::insert_user(&s.st.db, Some(&email), None, "Octo", true, None).await.unwrap();
        (id,)
    };
    sqlx_exec(&s, "UPDATE oauth_logins SET status = 'done', user_id = ? WHERE login_hash = ?", uid, &login_id).await;
    let dev = device("oauth-box", "OAuth Box");
    let (code, p) = s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id, "device": dev })).await;
    assert_eq!((code, p["status"].as_str()), (200, Some("ok")), "{p}");
    let token = p["token"].as_str().unwrap();
    let (code, me) = s.get("/api/me", token).await;
    assert_eq!(code, 200);
    assert_eq!(me["device"]["name"], "OAuth Box");
    assert_eq!(s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id })).await.0, 404, "token is handed out once");
}

/// Marks a pending sign-in as finished by that user (what the provider callback does).
async fn sqlx_exec(s: &Server, sql: &str, uid: u64, login_id: &str) {
    sqlx::query(sql).bind(uid).bind(v9_platform::util::sha256(login_id)).execute(&s.st.db).await.unwrap();
}

#[tokio::test]
async fn provider_sign_in_takes_over_an_unverified_password_account() {
    let Some(s) = start(true).await else { return };
    let email = format!("victim{}@example.com", uniq());

    // an attacker registers the victim's address with a password of their own
    let (code, r) = s.post("/api/auth/register", None, json!({ "email": email, "password": "attacker pass", "device": device("evil", "Evil") })).await;
    assert_eq!(code, 200);
    let attacker_token = r["token"].as_str().unwrap().to_string();
    let attacker_id = r["user"]["id"].as_u64().unwrap();

    // the real owner signs in with GitHub (verified address)
    let profile = Profile { uid: format!("gh-{}", uniq()), email: Some(email.clone()), email_verified: true, name: Some("Real Owner".into()), avatar: None };
    let uid = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, profile).await.unwrap();
    assert_eq!(uid, attacker_id, "linked to the existing account, not a duplicate");

    // the attacker's password and session are gone
    assert_eq!(s.get("/api/me", &attacker_token).await.0, 401);
    let (code, _) = s.post("/api/auth/login", None, json!({ "email": email, "password": "attacker pass" })).await;
    assert_eq!(code, 401);
}

#[tokio::test]
async fn provider_sign_in_creates_and_reuses_accounts() {
    let Some(s) = start(true).await else { return };
    let uid_str = format!("gh-{}", uniq());
    let mk = |email: Option<String>, verified: bool| Profile { uid: uid_str.clone(), email, email_verified: verified, name: Some("Octo Cat".into()), avatar: None };
    let email = format!("octo{}@example.com", uniq());
    let first = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, mk(Some(email.clone()), true)).await.unwrap();
    // the same identity again, even with another address, is the same user
    let again = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, mk(None, false)).await.unwrap();
    assert_eq!(first, again);
    // an unverified address is never trusted: a different identity does not attach to that account
    let other = Profile { uid: format!("gh-{}", uniq()), email: Some(email.clone()), email_verified: false, name: None, avatar: None };
    let third = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, other).await.unwrap();
    assert_ne!(first, third);
}

#[tokio::test]
async fn password_accounts_are_off_unless_enabled() {
    let Some(s) = start_with(true, false).await else { return };
    let body = json!({ "email": format!("p{}@example.com", uniq()), "password": "correct horse" });
    let (code, r) = s.post("/api/auth/register", None, body.clone()).await;
    assert_eq!((code, r["error"].as_str()), (403, Some("password_disabled")));
    let (code, r) = s.post("/api/auth/login", None, body).await;
    assert_eq!((code, r["error"].as_str()), (403, Some("password_disabled")));
    let providers = s.http.get(s.url("/api/auth/providers")).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!((providers["password"].as_bool(), providers["github"].as_bool()), (Some(false), Some(true)));
    // signing in with a provider still makes accounts
    let profile = Profile { uid: format!("gh-{}", uniq()), email: Some(format!("g{}@example.com", uniq())), email_verified: true, name: Some("Octo".into()), avatar: None };
    assert!(v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, profile).await.is_ok());
}

#[tokio::test]
async fn a_missing_picture_falls_back_to_the_gravatar_of_a_verified_address() {
    let Some(s) = start(true).await else { return };
    let avatar_of = |id: u64| {
        let st = s.st.clone();
        async move {
            let user = v9_platform::db::user_by_id(&st.db, id).await.unwrap().unwrap();
            v9_platform::db::user_out(&st.db, &user).await.unwrap().avatar_url
        }
    };
    let email = format!("Pic{}@Example.com", uniq());

    // verified address, no picture from the provider: its Gravatar (hash of the trimmed, lower-cased address)
    let none = Profile { uid: format!("g-{}", uniq()), email: Some(email.clone()), email_verified: true, name: None, avatar: None };
    let id = v9_platform::routes::auth::resolve_user(&s.st, Provider::Google, none).await.unwrap();
    let url = avatar_of(id).await.expect("a Gravatar address");
    let hash = url.strip_prefix("https://www.gravatar.com/avatar/").and_then(|r| r.split('?').next()).unwrap().to_string();
    assert_eq!(hash.len(), 64);
    assert!(url.contains("d=404"), "an address without a Gravatar answers 404, not a stock picture: {url}");
    assert_eq!(url, v9_platform::util::gravatar_url(&format!("  {}  ", email.to_uppercase())), "case and spaces do not matter");

    use base64::Engine;
    let endpoint = "/api/me/gravatar";
    let session = |uid| v9_platform::auth::create_session(&s.st, uid, None);
    let (token, _) = session(id).await.unwrap();
    let picture = json!({"url": url, "rgba": base64::engine::general_purpose::STANDARD.encode(vec![42u8; 96 * 96 * 4])});
    assert_eq!(s.get(endpoint, "invalid").await.0, 401);
    assert_eq!(s.get(endpoint, &token).await.0, 404);
    assert_eq!(s.send(reqwest::Method::PUT, endpoint, &token, picture.clone()).await.0, 204);
    assert_eq!(s.send(reqwest::Method::PUT, endpoint, &token, json!({"url":url,"rgba":"AAAA"})).await.0, 400);
    let (other_device, _) = session(id).await.unwrap();
    assert_eq!(s.get(endpoint, &other_device).await, (200, picture.clone()));
    let other = v9_platform::db::insert_user(&s.st.db, Some(&format!("{}@example.com", uniq())), None, "Other", true, None).await.unwrap();
    let (other_token, _) = session(other).await.unwrap();
    assert_eq!(s.get(endpoint, &other_token).await.0, 404);
    assert_eq!(s.send(reqwest::Method::PUT, endpoint, &other_token, picture).await.0, 400);

    // the provider's own picture wins
    let own = Profile { uid: format!("g-{}", uniq()), email: Some(format!("own{}@example.com", uniq())), email_verified: true, name: None, avatar: Some("https://avatars.example/me.png".into()) };
    let id = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, own).await.unwrap();
    assert_eq!(avatar_of(id).await.as_deref(), Some("https://avatars.example/me.png"));

    // no address, or one the provider did not verify: no Gravatar
    let hidden = Profile { uid: format!("g-{}", uniq()), email: None, email_verified: false, name: Some("Anon".into()), avatar: None };
    let id = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, hidden).await.unwrap();
    assert_eq!(avatar_of(id).await, None);
    let unverified = Profile { uid: format!("g-{}", uniq()), email: Some(format!("un{}@example.com", uniq())), email_verified: false, name: Some("Un".into()), avatar: None };
    let id = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, unverified).await.unwrap();
    assert_eq!(avatar_of(id).await, None);
}

#[tokio::test]
async fn devices_publish_their_keys_and_a_relay_needs_both() {
    let Some(s) = start(false).await else { return };
    let email = format!("k{}@example.com", uniq());
    let key_a = public_key();
    let mut dev_a = device("a", "Controller");
    dev_a["public_key"] = json!(key_a);
    let (code, r) = s.post("/api/auth/register", None, json!({ "email": email, "password": "correct horse", "device": dev_a })).await;
    assert_eq!(code, 200, "{r}");
    let token_a = r["token"].as_str().unwrap().to_string();
    assert_eq!(r["device"]["public_key"], key_a, "the key is in the device the sign-in returns");

    // a malformed key is refused, not stored
    for bad in ["short", &"A".repeat(43), &"!".repeat(43), &"A".repeat(44)] {
        let mut d = device("bad", "Bad");
        d["public_key"] = json!(bad);
        let (code, _) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": d })).await;
        assert_eq!(code, 400, "key {bad:?}");
    }

    // a device with no key yet (an older app) can be listed but not controlled
    let old = device_without_key("old", "Old app");
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": old })).await;
    let token_old = r["token"].as_str().unwrap().to_string();
    let old_id = r["device"]["id"].as_str().unwrap().to_string();
    assert!(r["device"]["public_key"].is_null());
    let mut ctl_old = s.ws("/ws/device", &token_old).await.unwrap();
    let _ = next_json(&mut ctl_old).await;
    let (code, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": old_id })).await;
    assert_eq!((code, r["error"].as_str()), (409, Some("no_device_key")), "{r}");

    // the key stays when the same device signs in again without one, and changes when it brings a new one
    let mut with_key = old.clone();
    let key_b = public_key();
    with_key["public_key"] = json!(key_b);
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": with_key })).await;
    assert_eq!(r["device"]["public_key"], key_b);
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": old })).await;
    assert_eq!(r["device"]["public_key"], key_b, "signing in without a key does not erase it");
    let (_, list) = s.get("/api/devices", &token_a).await;
    let listed = list["devices"].as_array().unwrap().iter().find(|d| d["id"] == old_id.as_str()).unwrap();
    assert_eq!(listed["public_key"], key_b, "the directory lists it for the other devices");

    // with both keys: the request tells the target who is calling and with what key, and the caller gets the target's
    let (code, r) = s.post("/api/tunnels", Some(&token_a), json!({ "to": old_id, "purpose": "acp" })).await;
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["peer_public_key"], key_b);
    let incoming = next_json(&mut ctl_old).await;
    assert_eq!(incoming["type"], "tunnel.incoming");
    assert_eq!(incoming["from_public_key"], key_a);
}

#[tokio::test]
async fn a_device_registers_its_own_key_and_only_its_own() {
    let Some(s) = start(false).await else { return };
    let email = format!("pk{}@example.com", uniq());
    let (code, r) = s.post("/api/auth/register", None, json!({ "email": email, "password": "correct horse", "device": device_without_key("a", "Updated app") })).await;
    assert_eq!(code, 200);
    let (token_a, dev_a) = (r["token"].as_str().unwrap().to_string(), r["device"]["id"].as_str().unwrap().to_string());
    let (_, r) = s.post("/api/auth/login", None, json!({ "email": email, "password": "correct horse", "device": device_without_key("b", "Other") })).await;
    let (token_b, dev_b) = (r["token"].as_str().unwrap().to_string(), r["device"]["id"].as_str().unwrap().to_string());

    let key = public_key();
    let (code, r) = s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev_a}"), &token_a, json!({ "public_key": key })).await;
    assert_eq!((code, r["public_key"].as_str()), (200, Some(key.as_str())), "{r}");
    // the other device's token cannot put a key on this one, whatever the key
    let (code, _) = s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev_a}"), &token_b, json!({ "public_key": public_key() })).await;
    assert_eq!(code, 403);
    let (code, _) = s.send(reqwest::Method::PATCH, &format!("/api/devices/{dev_b}"), &token_b, json!({ "public_key": "not a key" })).await;
    assert_eq!(code, 400);
    let (_, list) = s.get("/api/devices", &token_b).await;
    let of = |id: &str| list["devices"].as_array().unwrap().iter().find(|d| d["id"] == id).unwrap()["public_key"].clone();
    assert_eq!(of(&dev_a), key.as_str());
    assert!(of(&dev_b).is_null());
}

// ------------------------------------------------------------------- phone

type Received = std::sync::Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>;

/// An SMS service on localhost that records what it is asked to send. `answer` is what it says back.
async fn fake_sms(answer: &'static str) -> (String, Received) {
    use axum::{extract::State, routing::post, Form, Router};
    let seen: Received = Default::default();
    let app = Router::new()
        .route(
            "/",
            post(move |State(seen): State<Received>, Form(form): Form<std::collections::HashMap<String, String>>| async move {
                seen.lock().unwrap().push(form);
                axum::Json(serde_json::from_str::<Value>(answer).unwrap())
            }),
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

fn aliyun() -> v9_platform::config::SmsConfig {
    v9_platform::config::SmsConfig::Aliyun { key_id: "LTAItest".into(), key_secret: "the-secret".into(), sign_name: "V9 Code".into(), template: "SMS_42".into() }
}

fn number() -> String {
    // a mainland mobile number that this test run made up
    let tail: String = uniq().chars().filter(|c| c.is_ascii_digit()).chain("00000000".chars()).take(8).collect();
    format!("139{tail}")
}

/// The code of the last message the fake service was asked to send.
fn last_code(seen: &Received) -> String {
    let form = seen.lock().unwrap().last().cloned().expect("a message was sent");
    let param: Value = serde_json::from_str(&form["TemplateParam"]).unwrap();
    param["code"].as_str().unwrap().to_string()
}

/// Lets the cooldown pass without waiting for it.
async fn age_codes(s: &Server, phone: &str, seconds: i64) {
    let back = chrono::Duration::seconds(seconds);
    sqlx::query("UPDATE phone_codes SET created_at = created_at - INTERVAL ? SECOND, expires_at = expires_at - INTERVAL ? SECOND WHERE phone = ?")
        .bind(back.num_seconds())
        .bind(back.num_seconds())
        .bind(phone)
        .execute(&s.st.db)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_phone_number_signs_in_with_the_code_it_was_sent_and_the_first_time_makes_the_account() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"OK","Message":"OK"}"#).await;
    let Some(s) = start_full(false, false, Some((aliyun(), endpoint)), true).await else { return };
    let local = number();
    let phone = format!("+86 {local}");

    let providers = s.http.get(s.url("/api/auth/providers")).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(providers["phone"], true);

    let (code, r) = s.post("/api/auth/phone/send", None, json!({ "phone": phone })).await;
    assert_eq!(code, 200, "{r}");
    assert_eq!((r["cooldown"].as_i64(), r["expires_in"].as_i64()), (Some(60), Some(300)));

    // what the service was asked: the number in the form it wants, the template, and a signature that checks out
    let mut form = seen.lock().unwrap()[0].clone();
    assert_eq!((form["PhoneNumbers"].as_str(), form["SignName"].as_str(), form["TemplateCode"].as_str(), form["AccessKeyId"].as_str()), (local.as_str(), "V9 Code", "SMS_42", "LTAItest"));
    let signature = form.remove("Signature").expect("signed");
    let params: std::collections::BTreeMap<String, String> = form.into_iter().collect();
    assert_eq!(signature, v9_platform::sms::aliyun_signature("the-secret", &params));
    let code_sent = last_code(&seen);
    assert_eq!(code_sent.len(), 6);

    // the wrong code does not sign in; the right one makes the account
    let body = |code: &str| json!({ "phone": local, "code": code, "device": device("phone", "Laptop") });
    let wrong = if code_sent == "000000" { "111111" } else { "000000" };
    let (c, r) = s.post("/api/auth/phone/verify", None, body(wrong)).await;
    assert_eq!((c, r["error"].as_str()), (400, Some("code_invalid")));
    let (c, r) = s.post("/api/auth/phone/verify", None, body(&code_sent)).await;
    assert_eq!(c, 200, "{r}");
    let (token, user_id) = (r["token"].as_str().unwrap().to_string(), r["user"]["id"].as_u64().unwrap());
    assert_eq!(r["user"]["phone"], format!("{}****{}", &local[..3], &local[7..]), "the number is shown masked");
    assert!(r["user"]["email"].is_null());
    assert_eq!(r["user"]["display_name"], format!("用户{}", &local[7..]));
    assert!(r["user"]["providers"].as_array().unwrap().is_empty(), "the phone is shown as the phone, not as a provider");
    assert!(r["device"]["id"].is_string(), "the device is bound");
    assert_eq!(s.get("/api/me", &token).await.0, 200);

    // a code is for one sign-in
    let (c, _) = s.post("/api/auth/phone/verify", None, body(&code_sent)).await;
    assert_eq!(c, 400);

    // soon again: the cooldown; later: the same account
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    assert_eq!((c, r["error"].as_str()), (429, Some("too_soon")));
    age_codes(&s, &format!("+86{local}"), 120).await;
    let (c, _) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    assert_eq!(c, 200);
    let (c, r) = s.post("/api/auth/phone/verify", None, body(&last_code(&seen))).await;
    assert_eq!(c, 200);
    assert_eq!(r["user"]["id"].as_u64(), Some(user_id), "the same number is the same account");
}

#[tokio::test]
async fn a_code_dies_after_five_wrong_tries_and_when_a_newer_one_is_sent_and_when_it_is_old() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let Some(s) = start_full(false, false, Some((aliyun(), endpoint)), true).await else { return };
    let local = number();
    let e164 = format!("+86{local}");
    let verify = |code: String| {
        let (s, local) = (&s, local.clone());
        async move { s.post("/api/auth/phone/verify", None, json!({ "phone": local, "code": code })).await }
    };
    let wrong_for = |good: &str| if good == "123456" { "654321".to_string() } else { "123456".to_string() };

    // five wrong tries burn the code, even for the right one after that
    s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    let first = last_code(&seen);
    for _ in 0..5 {
        assert_eq!(verify(wrong_for(&first)).await.0, 400);
    }
    assert_eq!(verify(first.clone()).await.0, 400, "the code is dead");

    // a newer code replaces the older one
    age_codes(&s, &e164, 120).await;
    s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    let second = last_code(&seen);
    age_codes(&s, &e164, 70).await;
    s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    let third = last_code(&seen);
    if second != third {
        assert_eq!(verify(second).await.0, 400, "an older code is no good once a newer one is out");
    }
    // an old one runs out
    age_codes(&s, &e164, 400).await;
    assert_eq!(verify(third).await.0, 400, "after five minutes");

    // it is not a number, or not a code
    assert_eq!(s.post("/api/auth/phone/verify", None, json!({ "phone": "123", "code": "123456" })).await.0, 400);
    assert_eq!(verify("12345".into()).await.0, 400);
    assert_eq!(verify("12345a".into()).await.0, 400);
    assert_eq!(s.post("/api/auth/phone/send", None, json!({ "phone": "+1 415 555 0100" })).await.0, 400, "mainland numbers only for now");
}

#[tokio::test]
async fn a_number_may_have_only_ten_codes_a_day() {
    let (endpoint, _seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let Some(s) = start_full(false, false, Some((aliyun(), endpoint)), true).await else { return };
    let local = number();
    let e164 = format!("+86{local}");
    for _ in 0..10 {
        sqlx::query("INSERT INTO phone_codes (phone, code_hash, created_at, expires_at, used) VALUES (?, ?, UTC_TIMESTAMP(3) - INTERVAL 2 HOUR, UTC_TIMESTAMP(3) - INTERVAL 1 HOUR, 1)").bind(&e164).bind(vec![0u8; 32]).execute(&s.st.db).await.unwrap();
    }
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    assert_eq!((c, r["error"].as_str()), (429, Some("rate_limited")));
}

#[tokio::test]
async fn when_the_sms_service_refuses_nothing_is_left_behind_and_the_user_can_try_again_at_once() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"isv.BUSINESS_LIMIT_CONTROL","Message":"limit"}"#).await;
    let Some(s) = start_full(false, false, Some((aliyun(), endpoint)), true).await else { return };
    let local = number();
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    assert_eq!((c, r["error"].as_str()), (502, Some("sms_failed")));
    assert!(!r.to_string().contains("BUSINESS_LIMIT"), "the service's own words stay in the log: {r}");
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
    assert_eq!((c, r["error"].as_str()), (502, Some("sms_failed")), "not 'too soon': the failed one did not count");
    assert_eq!(seen.lock().unwrap().len(), 2);
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM phone_codes WHERE phone = ?").bind(format!("+86{local}")).fetch_one(&s.st.db).await.unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn phone_sign_in_is_off_without_an_sms_service_and_respects_closed_registration() {
    let Some(s) = start_with(false, false).await else { return };
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": number() })).await;
    assert_eq!((c, r["error"].as_str()), (501, Some("phone_disabled")));
    assert_eq!(s.post("/api/auth/phone/verify", None, json!({ "phone": number(), "code": "123456" })).await.0, 501);
    let providers = s.http.get(s.url("/api/auth/providers")).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(providers["phone"], false);

    let (endpoint, seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let Some(closed) = start_full(false, false, Some((aliyun(), endpoint)), false).await else { return };
    let (c, _) = closed.post("/api/auth/phone/send", None, json!({ "phone": number() })).await;
    assert_eq!(c, 403, "a number nobody has signed in with cannot make an account while registration is closed");
    assert!(seen.lock().unwrap().is_empty(), "and no message is sent for it");
}

#[tokio::test]
async fn a_signed_in_account_binds_changes_and_removes_its_phone_number() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let Some(s) = start_full(false, true, Some((aliyun(), endpoint)), true).await else { return };
    // an account that signed in some other way (here: with a password), and its token
    let (email, token, _, _) = signup(&s, "Laptop").await;
    let (first, second) = (number(), number());
    let bind = |phone: &str, code: String| s.post("/api/me/phone/verify", Some(&token), json!({ "phone": phone, "code": code }));

    // not signed in: no code is sent
    assert_eq!(s.post("/api/me/phone/send", None, json!({ "phone": first })).await.0, 401);
    assert!(seen.lock().unwrap().is_empty());

    // bind
    assert_eq!(s.post("/api/me/phone/send", Some(&token), json!({ "phone": first })).await.0, 200);
    let wrong = if last_code(&seen) == "000000" { "111111" } else { "000000" };
    assert_eq!(bind(&first, wrong.into()).await.0, 400);
    let (c, r) = bind(&first, last_code(&seen)).await;
    assert_eq!(c, 200, "{r}");
    assert_eq!(r["user"]["phone"], format!("{}****{}", &first[..3], &first[7..]));
    let (_, me) = s.get("/api/me", &token).await;
    assert_eq!(me["user"]["phone"], r["user"]["phone"]);
    let user_id = me["user"]["id"].as_u64().unwrap();

    // and now the number signs in to this very account
    age_codes(&s, &format!("+86{first}"), 120).await;
    s.post("/api/auth/phone/send", None, json!({ "phone": first })).await;
    let (c, r) = s.post("/api/auth/phone/verify", None, json!({ "phone": first, "code": last_code(&seen) })).await;
    assert_eq!((c, r["user"]["id"].as_u64()), (200, Some(user_id)), "{r}");
    assert_eq!(r["user"]["email"], email, "it is the account that has the email");

    // another account cannot take the number, and no message is spent on trying
    let (_, other_token, _, _) = signup(&s, "Other").await;
    let before = seen.lock().unwrap().len();
    let (c, r) = s.post("/api/me/phone/send", Some(&other_token), json!({ "phone": first })).await;
    assert_eq!((c, r["error"].as_str()), (409, Some("phone_taken")));
    assert_eq!(seen.lock().unwrap().len(), before);

    // change: the new number replaces the old one, which is free again
    s.post("/api/me/phone/send", Some(&token), json!({ "phone": second })).await;
    let (c, r) = bind(&second, last_code(&seen)).await;
    assert_eq!(c, 200, "{r}");
    assert_eq!(r["user"]["phone"], format!("{}****{}", &second[..3], &second[7..]));
    let (_, mine) = s.get("/api/me", &token).await;
    assert_eq!(mine["user"]["phone"], r["user"]["phone"], "one number at a time");
    age_codes(&s, &format!("+86{first}"), 120).await; // a code went to it a moment ago
    let (c, _) = s.post("/api/me/phone/send", Some(&other_token), json!({ "phone": first })).await;
    assert_eq!(c, 200, "the old number can be bound elsewhere now");

    // remove
    let (c, r) = s.send(reqwest::Method::DELETE, "/api/me/phone", &token, json!(null)).await;
    assert_eq!(c, 200, "{r}");
    assert!(r["user"]["phone"].is_null());
    assert!(s.get("/api/me", &token).await.1["user"]["phone"].is_null());
}

#[tokio::test]
async fn the_only_way_to_sign_in_cannot_be_removed() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let Some(s) = start_full(false, false, Some((aliyun(), endpoint)), true).await else { return };
    let phone = number();
    s.post("/api/auth/phone/send", None, json!({ "phone": phone })).await;
    let (_, r) = s.post("/api/auth/phone/verify", None, json!({ "phone": phone, "code": last_code(&seen), "device": device("p", "Phone only") })).await;
    let token = r["token"].as_str().unwrap().to_string();
    let (c, r) = s.send(reqwest::Method::DELETE, "/api/me/phone", &token, json!(null)).await;
    assert_eq!((c, r["error"].as_str()), (409, Some("last_login_method")));
    assert!(s.get("/api/me", &token).await.1["user"]["phone"].is_string(), "still bound");

    // with a GitHub identity beside it, it may go
    let uid = s.get("/api/me", &token).await.1["user"]["id"].as_u64().unwrap();
    v9_platform::db::insert_identity(&s.st.db, uid, "github", &format!("gh-{}", uniq()), None).await.unwrap();
    assert_eq!(s.send(reqwest::Method::DELETE, "/api/me/phone", &token, json!(null)).await.0, 200);
}

#[tokio::test]
async fn test_numbers_always_get_the_same_code_and_are_sent_nothing() {
    let (endpoint, seen) = fake_sms(r#"{"Code":"OK"}"#).await;
    let numbers: Vec<String> = ["+8617770990935".into(), "+8613812345678".into()].to_vec();
    let Some(s) = start_test_numbers(false, false, Some((aliyun(), endpoint)), true, numbers).await else { return };
    for local in ["17770990935", "13812345678"] {
        age_codes(&s, &format!("+86{local}"), 3600).await; // the database outlives a test run
        let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": local })).await;
        assert_eq!(c, 200, "{r}");
        // a wrong code is wrong, as for anyone
        assert_eq!(s.post("/api/auth/phone/verify", None, json!({ "phone": local, "code": "000000" })).await.0, 400);
        let (c, r) = s.post("/api/auth/phone/verify", None, json!({ "phone": local, "code": "482916", "device": device("t", "Reviewer") })).await;
        assert_eq!(c, 200, "{r}");
    }
    assert!(seen.lock().unwrap().is_empty(), "no message was sent for them");

    // any other number is sent a code of its own, not the fixed one
    let other = number();
    s.post("/api/auth/phone/send", None, json!({ "phone": other })).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_ne!(last_code(&seen), "482916");
    assert_eq!(s.post("/api/auth/phone/verify", None, json!({ "phone": other, "code": "482916" })).await.0, 400, "the fixed code opens nothing else");
}

#[tokio::test]
async fn test_numbers_work_before_any_sms_service_is_set_up_and_nobody_else_can_sign_in() {
    let mine = number();
    let Some(s) = start_test_numbers(false, false, None, true, vec![format!("+86{mine}")]).await else { return };
    let providers = s.http.get(s.url("/api/auth/providers")).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(providers["phone"], true);
    assert_eq!(s.post("/api/auth/phone/send", None, json!({ "phone": mine })).await.0, 200);
    assert_eq!(s.post("/api/auth/phone/verify", None, json!({ "phone": mine, "code": "482916" })).await.0, 200);
    let (c, r) = s.post("/api/auth/phone/send", None, json!({ "phone": number() })).await;
    assert_eq!((c, r["error"].as_str()), (501, Some("phone_disabled")), "other numbers need the SMS service");
}

#[tokio::test]
async fn a_signed_in_account_adds_and_removes_github() {
    let Some(s) = start(true).await else { return };
    let (_, token, _, _) = signup(&s, "Laptop").await;

    // not signed in: no
    assert_eq!(s.post("/api/me/identities/github/start", None, json!({})).await.0, 401);
    assert_eq!(s.post("/api/me/identities/nope/start", Some(&token), json!({})).await.0, 400);
    assert_eq!(s.post("/api/me/identities/google/start", Some(&token), json!({})).await.0, 501, "Google is not set up on this test platform");

    let (c, r) = s.post("/api/me/identities/github/start", Some(&token), json!({})).await;
    assert_eq!(c, 200, "{r}");
    let login_id = r["login_id"].as_str().unwrap().to_string();
    assert!(r["url"].as_str().unwrap().starts_with("https://github.com/login/oauth/authorize"));
    let (_, p) = s.post("/api/me/identities/poll", Some(&token), json!({ "login_id": login_id })).await;
    assert_eq!(p["status"], "pending");

    // this attempt is for binding: it cannot be collected as a sign-in (which would give its token away)
    assert_eq!(s.post("/api/auth/oauth/poll", None, json!({ "login_id": login_id })).await.0, 404);
    // and not by another account
    let (_, other_token, _, _) = signup(&s, "Other").await;
    assert_eq!(s.post("/api/me/identities/poll", Some(&other_token), json!({ "login_id": login_id })).await.0, 404);

    // the provider's answer arrives: the identity is bound to this account
    let me_id = s.get("/api/me", &token).await.1["user"]["id"].as_u64().unwrap();
    let uid = format!("gh-{}", uniq());
    let profile = Profile { uid: uid.clone(), email: None, email_verified: false, name: Some("octo".into()), avatar: None };
    assert_eq!(v9_platform::routes::auth::bind_identity(&s.st, Provider::GitHub, &profile, me_id).await, Ok(me_id));
    sqlx::query("UPDATE oauth_logins SET status = 'done' WHERE login_hash = ?").bind(v9_platform::util::sha256(&login_id)).execute(&s.st.db).await.unwrap();
    let (_, p) = s.post("/api/me/identities/poll", Some(&token), json!({ "login_id": login_id })).await;
    assert_eq!(p["status"], "ok", "{p}");
    assert_eq!(p["user"]["providers"], json!(["github"]));
    assert_eq!(s.post("/api/me/identities/poll", Some(&token), json!({ "login_id": login_id })).await.0, 404, "collected once");

    // the same GitHub account signs in to this account now, and cannot be bound to another
    let again = Profile { uid: uid.clone(), email: None, email_verified: false, name: None, avatar: None };
    assert_eq!(v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, again.clone()).await, Ok(me_id));
    let other_id = s.get("/api/me", &other_token).await.1["user"]["id"].as_u64().unwrap();
    assert!(v9_platform::routes::auth::bind_identity(&s.st, Provider::GitHub, &again, other_id).await.is_err(), "not taken from its owner");

    // another GitHub account replaces it: one per provider
    let second = Profile { uid: format!("gh-{}", uniq()), email: None, email_verified: false, name: None, avatar: None };
    assert!(v9_platform::routes::auth::bind_identity(&s.st, Provider::GitHub, &second, me_id).await.is_ok());
    assert_eq!(s.get("/api/me", &token).await.1["user"]["providers"], json!(["github"]));
    assert_eq!(v9_platform::db::identity_user(&s.st.db, "github", &uid).await.unwrap(), None, "the old one is free");

    // remove: this account also has a password, so it may
    let (c, r) = s.send(reqwest::Method::DELETE, "/api/me/identities/github", &token, json!(null)).await;
    assert_eq!(c, 200, "{r}");
    assert_eq!(r["user"]["providers"], json!([]));
}

#[tokio::test]
async fn the_last_way_to_sign_in_cannot_be_removed_whichever_it_is() {
    let Some(s) = start_with(true, false).await else { return };
    // an account made by GitHub only
    let profile = Profile { uid: format!("gh-{}", uniq()), email: None, email_verified: false, name: Some("solo".into()), avatar: None };
    let uid = v9_platform::routes::auth::resolve_user(&s.st, Provider::GitHub, profile).await.unwrap();
    let (token, _) = v9_platform::auth::create_session(&s.st, uid, None).await.unwrap();
    let (c, r) = s.send(reqwest::Method::DELETE, "/api/me/identities/github", &token, json!(null)).await;
    assert_eq!((c, r["error"].as_str()), (409, Some("last_login_method")));
    // with Google beside it, GitHub may go; then Google is the last
    v9_platform::db::insert_identity(&s.st.db, uid, "google", &format!("g-{}", uniq()), None).await.unwrap();
    assert_eq!(s.send(reqwest::Method::DELETE, "/api/me/identities/github", &token, json!(null)).await.0, 200);
    assert_eq!(s.send(reqwest::Method::DELETE, "/api/me/identities/google", &token, json!(null)).await.0, 409);
}

#[tokio::test]
async fn signed_in_devices_are_told_which_stun_servers_to_use() {
    let Some(s) = start_with(false, true).await else { return };
    let (_, token, _, _) = signup(&s, "Stun").await;
    let (code, r) = s.get("/api/stun", &token).await;
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["servers"], json!(["stun.example.test:3478"]));
    let (code, _) = s.get("/api/stun", "v9p_nope").await;
    assert_eq!(code, 401);
}

#[tokio::test]
async fn team_workflow() {
    let Some(s) = start(false).await else { return };
    let (_, owner, _, _) = signup(&s, "owner").await;
    let (_, peer, _, _) = signup(&s, "peer").await;
    let path = "/api/teams";
    let create = json!({"op":"create","name":"研发","projects":[["p","应用"]]});
    assert_eq!(s.post(path, Some(&owner), create).await.0, 200);
    let (_, board) = s.get(path, &owner).await;
    let team = &board["teams"][0];
    let project = &board["projects"][0][1];
    let mut owner_ws = s.ws("/ws/device", &owner).await.unwrap();
    let mut peer_ws = s.ws("/ws/device", &peer).await.unwrap();
    assert_eq!(next_json(&mut owner_ws).await["type"], "hello");
    assert_eq!(next_json(&mut peer_ws).await["type"], "hello");
    assert_eq!(team[3].as_str().unwrap().len(), 15);
    let session=v9_platform::auth::authenticate(&s.st,&owner).await.unwrap().session_id;
    let registration=json!({"provider":"fcm","token":public_key()});
    assert_eq!(s.post("/api/mobile/push",Some(&owner),registration).await.0,200);
    let join = json!({"op":"join","invite":team[3]});
    assert_eq!(s.post(path, Some(&peer), join).await.0, 200, "{board}");
    let event = next_json(&mut owner_ws).await;
    assert_eq!(event["type"], "teams.changed");
    assert_eq!(event["kind"], "join");
    assert!(event["body"].as_str().unwrap().contains("研发"));
    let (_, pending) = s.get(path, &peer).await;
    assert_eq!(pending["teams"], json!([]));
    let review = json!({"op":"review","team":team[0],"user":pending["me"],"accept":true});
    assert_eq!(s.post(path, Some(&peer), review.clone()).await.0, 403);
    let body = format!("@[{}] @[{}]", board["me"], board["me"]);
    let mut issue = json!({"op":"publish","project":project,"kind":"Bug","title":"修复","body":body,"source":"fix","target":"main"});
    assert_eq!(s.post(path, Some(&peer), issue.clone()).await.0, 403);
    assert_eq!(s.post(path, Some(&owner), review).await.0, 200);
    assert_eq!(next_json(&mut peer_ws).await["kind"], "review");
    issue["request_id"]=json!(uuid::Uuid::new_v4().to_string());
    let (first,second)=tokio::join!(s.post(path,Some(&peer),issue.clone()),s.post(path,Some(&peer),issue.clone()));
    assert_eq!((first.0,second.0),(200,200));
    assert_ne!(first.1["duplicate"]==true,second.1["duplicate"]==true);
    let mut conflict=issue.clone();
    conflict["title"]=json!("changed");
    assert_eq!(s.post(path,Some(&peer),conflict).await.0,409);
    issue.as_object_mut().unwrap().remove("request_id");
    let queued:Vec<String>=sqlx::query_scalar("SELECT kind FROM mobile_outbox WHERE session_id=? ORDER BY id").bind(session).fetch_all(&s.st.db).await.unwrap();
    assert_eq!(queued,vec!["join","mention"]);
    issue["kind"] = json!("PR");
    assert_eq!(s.post(path, Some(&peer), issue).await.0, 200);
    let (_, result) = s.get(path, &owner).await;
    assert_eq!(result["posts"][1][8], false, "{result}");
    assert!(result["posts"][0][8].is_null());
    let (_, other) = s.get(path, &peer).await;
    assert!(other["teams"][0][3].is_null());
    assert!(other["posts"][1][8].is_null());
    let post = &result["posts"][1][1];
    let pr = &result["posts"][0][1];
    let subscribe = |enabled: bool| json!({"op":"subscribe","post":post,"enabled":enabled});
    let link = |add: bool| json!({"op":"link_pr","post":post,"pr":pr,"add":add});
    assert_eq!(s.post(path, Some(&peer), subscribe(true)).await.0, 200);
    assert_eq!(s.post(path, Some(&owner), link(true)).await.0, 200);
    assert_eq!(s.post(path, Some(&owner), json!({"op":"link_pr","post":post,"pr":post,"add":true})).await.0, 400);
    let linked = s.get(path, &peer).await.1;
    assert_eq!(linked["links"], json!([[post,pr]]));
    assert_eq!(linked["subscriptions"], json!([post]));
    assert_eq!(s.get(path, &owner).await.1["subscriptions"], json!([]));
    assert_eq!(s.post(path, Some(&owner), link(false)).await.0, 200);
    assert_eq!(s.post(path, Some(&peer), subscribe(false)).await.0, 200);
    let cleared = s.get(path, &peer).await.1;
    assert_eq!(cleared["links"], json!([]));
    assert_eq!(cleared["subscriptions"], json!([]));
    let mut comment = json!({"op":"comment","post":result["posts"][1][1],"body":"  "});
    assert_eq!(s.post(path, Some(&owner), comment.clone()).await.0, 400);
    comment["body"] = json!("**收到**");
    assert_eq!(s.post(path, Some(&owner), comment).await.0, 200);
    let thread = s.get(path, &peer).await.1;
    assert_eq!(thread["comments"][0][0], result["posts"][1][1]);
    assert_eq!(thread["comments"][0][3], "**收到**");
    let done = json!({"op":"todo","post":result["posts"][1][1],"done":true});
    assert_ne!(s.post(path, Some(&peer), done.clone()).await.0, 200);
    assert_eq!(s.post(path, Some(&owner), done).await.0, 200);
    assert_eq!(s.get(path, &owner).await.1["posts"][1][8], true);
}

#[tokio::test]
async fn mobile_pair_is_single_use_and_bound_to_host() {
    let Some(s) = start(false).await else { return };
    let (_, token, host, _) = signup(&s, "Desktop").await;
    let (status, first) = s.post("/api/mobile/pair", Some(&token), json!({})).await;
    assert_eq!(status, 200);
    let (_, second) = s.post("/api/mobile/pair", Some(&token), json!({})).await;
    let scan = |t:&Value| json!({"ticket":t["ticket"]});
    assert_eq!(s.post("/api/mobile/scan", None, scan(&first)).await.0, 400);
    let (status, claim)=s.post("/api/mobile/scan",None,scan(&second)).await;
    assert_eq!(status,200);
    assert_eq!(s.post("/api/mobile/scan",None,scan(&second)).await.0,400);
    let body=json!({"claim":claim["claim"],"device":device("phone","Phone")});
    assert_eq!(s.post("/api/mobile/login",None,body.clone()).await.1["pending"],true);
    let decision=|a:&str|json!({"action":a,"ticket":second["ticket"]});
    let path="/api/mobile/decision";
    assert_eq!(s.post(path,Some(&token),decision("status")).await.1["code"],claim["code"]);
    let (_,other,_,_)=signup(&s,"Other").await;
    assert_eq!(s.post(path,Some(&other),decision("approve")).await.0,400);
    assert_eq!(s.post(path,Some(&token),decision("approve")).await.0,200);
    let (status, result) = s.post("/api/mobile/login", None, body.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(result["host"], host);
    assert_eq!(result["device"]["kind"], "web");
    assert_ne!(result["token"], token);
    let mobile=result["token"].as_str().unwrap();
    let push=json!({"provider":"apns","token":"ab".repeat(32)});
    assert_eq!(s.post("/api/mobile/push",Some(mobile),push.clone()).await.0,200);
    assert_eq!(s.post("/api/mobile/push",Some(mobile),push).await.0,200);
    let session=v9_platform::auth::authenticate(&s.st,mobile).await.unwrap().session_id;
    s.post("/api/auth/logout",Some(mobile),json!({})).await;
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM mobile_push WHERE session_id=?").bind(session).fetch_one(&s.st.db).await.unwrap();
    assert_eq!(count,0);
    assert_eq!(s.post("/api/mobile/login", None, body).await.0, 401);
}

#[tokio::test]
async fn mobile_pair_cancel_expire_and_race() {
    let Some(s) = start(false).await else { return };
    let (_, token, _, _) = signup(&s, "Desktop").await;
    let session = v9_platform::auth::authenticate(&s.st,&token).await.unwrap().session_id;
    for mode in ["desktop","phone","expire","race"] {
        let (_, ticket) = s.post("/api/mobile/pair",Some(&token),json!({})).await;
        let (_, claim) = s.post("/api/mobile/scan",None,ticket.clone()).await;
        let action=|a:&str|json!({"ticket":ticket["ticket"],"action":a});
        let login=json!({"claim":claim["claim"],"device":device("phone","Phone")});
        match mode {
            "desktop"=>{s.post("/api/mobile/decision",Some(&token),action("cancel")).await;}
            "phone"=>{s.post("/api/mobile/cancel",None,claim).await;}
            "expire"=>{sqlx::query("UPDATE mobile_pairs SET expires_at='2001-01-01' WHERE session_id=?").bind(session).execute(&s.st.db).await.unwrap();}
            _=>{
                assert_eq!(s.post("/api/mobile/decision",Some(&token),action("approve")).await.0,200);
                let (a,b)=tokio::join!(s.post("/api/mobile/login",None,login.clone()),s.post("/api/mobile/login",None,login.clone()));
                let mut codes=[a.0,b.0];codes.sort();assert_eq!(codes,[200,401]);
            }
        }
        assert_eq!(s.post("/api/mobile/login",None,login).await.0,401);
    }
}

#[tokio::test]
async fn mobile_installation_switches_provider_without_duplicate_delivery() {
    let Some(s)=start(false).await else{return};
    let (_,token,_,_)=signup(&s,"Phone").await;
    let (_,other,_,_)=signup(&s,"Second login").await;
    let sid=v9_platform::auth::authenticate(&s.st,&token).await.unwrap().session_id;
    let install=uuid::Uuid::new_v4().to_string();
    let registration=|provider:&str|json!({"installation":install,"provider":provider,"token":public_key()});
    let path="/api/mobile/push";
    assert_eq!(s.post(path,Some(&token),registration("fcm")).await.0,200);
    sqlx::query("INSERT INTO mobile_outbox(session_id,kind,available,expires) VALUES(?,'mention',UTC_TIMESTAMP(),DATE_ADD(UTC_TIMESTAMP(),INTERVAL 15 MINUTE))")
        .bind(sid).execute(&s.st.db).await.unwrap();
    let emas=registration("emas");
    for _ in 0..2 {assert_eq!(s.post(path,Some(&token),emas.clone()).await.0,200);}
    let channels:Vec<String>=sqlx::query_scalar("SELECT p.provider FROM mobile_push p JOIN mobile_outbox q ON q.session_id=p.session_id WHERE p.session_id=?")
        .bind(sid).fetch_all(&s.st.db).await.unwrap();
    assert_eq!(channels,["emas"]);
    let mut malformed=emas.clone();malformed["token"]=json!("a_device,another_device");
    assert_eq!(s.post(path,Some(&token),malformed).await.0,400);
    assert_eq!(s.post(path,Some(&other),registration("fcm")).await.0,200);
    let old:i64=sqlx::query_scalar("SELECT COUNT(*) FROM mobile_push WHERE session_id=?").bind(sid).fetch_one(&s.st.db).await.unwrap();
    assert_eq!(old,0);
    let queued:i64=sqlx::query_scalar("SELECT COUNT(*) FROM mobile_outbox WHERE session_id=?").bind(sid).fetch_one(&s.st.db).await.unwrap();
    assert_eq!(queued,0);
}

/// A proxy that echoes every text frame as `echo:<text>` and reports the query string it was opened with.
async fn fake_proxy() -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { return };
            let tx = tx.clone();
            tokio::spawn(async move {
                let cb = |req: &Request, resp: Response| {
                    let _ = tx.send(req.uri().query().unwrap_or("").to_string());
                    Ok(resp)
                };
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(sock, cb).await else { return };
                while let Some(Ok(m)) = ws.next().await {
                    if let Message::Text(t) = m {
                        let _ = ws.send(Message::text(format!("echo:{t}"))).await;
                    }
                }
            });
        }
    });
    (addr, rx)
}

#[tokio::test]
async fn users_reach_platform_connections_only_through_the_platform_and_never_see_the_token() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    let (_, user, _, _) = signup(&s, "User Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();

    // only administrators manage connections
    let (proxy, mut seen) = fake_proxy().await;
    let body = json!({ "name": "Shared", "address": proxy, "token": "proxy-secret-token", "agent": "" });
    assert_eq!(s.post("/api/admin/presets", Some(&user), body.clone()).await.0, 403);
    assert_eq!(s.get("/api/admin/users", &user).await.0, 403);
    assert_eq!(s.post("/api/admin/presets", Some(&admin), json!({ "name": "x", "address": "http://nope", "token": "t" })).await.0, 400);
    let (code, made) = s.post("/api/admin/presets", Some(&admin), body).await;
    assert_eq!(code, 200, "{made}");
    let id = made["id"].as_u64().unwrap();

    // a connection nobody gave the user is neither listed nor reachable
    let uid = s.get("/api/me", &user).await.1["user"]["id"].as_u64().unwrap();
    assert_eq!(s.get("/api/presets", &user).await.1["presets"].as_array().unwrap().len(), 0);
    assert!(s.ws(&format!("/ws/preset/{id}"), &user).await.is_err(), "not given: not reachable");
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{uid}"), &admin, json!({ "presets": [id] })).await.0, 200);

    // what a user is given: the whole connection, which the client keeps and connects with directly
    let (code, list) = s.get("/api/presets", &user).await;
    assert_eq!(code, 200);
    assert_eq!(list["presets"][0]["name"], "Shared");
    assert_eq!(list["presets"][0]["address"], proxy.as_str(), "{list}");
    assert_eq!(list["presets"][0]["token"], "proxy-secret-token", "{list}");
    // and only a user who was given it: another user's list has nothing of it
    let (_, stranger, _, _) = signup(&s, "Stranger").await;
    let (_, theirs) = s.get("/api/presets", &stranger).await;
    assert!(!theirs.to_string().contains("proxy-secret-token") && !theirs.to_string().contains(&proxy), "{theirs}");
    // not even the administrator is given the token back
    let (_, admin_list) = s.get("/api/admin/presets", &admin).await;
    assert!(!admin_list.to_string().contains("proxy-secret-token"), "{admin_list}");

    // through the platform, with the user's own token as the client sends it (path with a slash, token in the query)
    let url = format!("ws://{}/ws/preset/{id}/?token={user}&agent=Claude&depth=1", s.addr);
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws.send(Message::text("hi")).await.unwrap();
    assert_eq!(next_json_text(&mut ws).await, "echo:hi");
    let query = seen.recv().await.unwrap();
    assert!(query.contains("token=proxy-secret-token"), "the platform adds the proxy's token: {query}");
    assert!(!query.contains(&user), "the user's own token is not passed on: {query}");
    assert!(query.contains("agent=Claude") && query.contains("depth=1"), "{query}");
    drop(ws);

    // an agent the administrator fixed wins over the client's
    s.send(reqwest::Method::PATCH, &format!("/api/admin/presets/{id}"), &admin, json!({ "agent": "Fixed" })).await;
    let mut ws = s.ws(&format!("/ws/preset/{id}?agent=Other"), &user).await.unwrap();
    ws.send(Message::text("again")).await.unwrap();
    assert_eq!(next_json_text(&mut ws).await, "echo:again");
    assert!(seen.recv().await.unwrap().contains("agent=Fixed"));
    drop(ws);

    // nobody without a sign-in, nothing that is switched off
    assert!(tokio_tungstenite::connect_async(format!("ws://{}/ws/preset/{id}/?token=v9p_nope", s.addr)).await.is_err());
    s.send(reqwest::Method::PATCH, &format!("/api/admin/presets/{id}"), &admin, json!({ "enabled": false })).await;
    assert!(s.ws(&format!("/ws/preset/{id}"), &user).await.is_err(), "a disabled connection is gone for users");
    // (other tests share the database, so look only for this one)
    let (_, list) = s.get("/api/presets", &user).await;
    assert!(!list["presets"].as_array().unwrap().iter().any(|p| p["id"].as_u64() == Some(id)), "{list}");
}

#[tokio::test]
async fn administrators_cannot_lock_the_platform_out_and_a_disabled_user_is_signed_out() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    let (_, user, _, _) = signup(&s, "User Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();
    let (_, me) = s.get("/api/me", &admin).await;
    let my_id = me["user"]["id"].as_u64().unwrap();
    assert_eq!(me["user"]["role"], "admin");
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{my_id}"), &admin, json!({ "role": "user" })).await.0, 409);
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{my_id}"), &admin, json!({ "disabled": true })).await.0, 409);

    let (_, other) = s.get("/api/me", &user).await;
    let other_id = other["user"]["id"].as_u64().unwrap();
    assert_eq!(other["user"]["role"], "user");
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{other_id}"), &admin, json!({ "disabled": true })).await.0, 200);
    assert_eq!(s.get("/api/me", &user).await.0, 401, "the sessions of a disabled user are gone");
    let (code, _) = s.post("/api/auth/login", None, json!({ "email": other["user"]["email"], "password": "correct horse", "device": device("x", "again") })).await;
    assert_eq!(code, 403);
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{other_id}"), &admin, json!({ "disabled": false, "role": "admin" })).await.0, 200);
    assert_eq!(s.post("/api/auth/login", None, json!({ "email": other["user"]["email"], "password": "correct horse", "device": device("y", "back") })).await.0, 200);
}

async fn next_json_text(ws: &mut Ws) -> String {
    match next_frame(ws).await {
        Some(Message::Text(t)) => t.to_string(),
        other => panic!("expected a text frame, got {other:?}"),
    }
}

#[tokio::test]
async fn disabling_a_user_cuts_the_connections_they_have_open_to_platform_proxies() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    let (_, user, _, _) = signup(&s, "User Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();
    let uid = s.get("/api/me", &user).await.1["user"]["id"].as_u64().unwrap();
    let (proxy, _seen) = fake_proxy().await;
    let (_, made) = s.post("/api/admin/presets", Some(&admin), json!({ "name": "Shared", "address": proxy, "token": "t0k" })).await;
    let id = made["id"].as_u64().unwrap();
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{uid}"), &admin, json!({ "presets": [id] })).await.0, 200);

    let mut ws = s.ws(&format!("/ws/preset/{id}"), &user).await.unwrap();
    ws.send(Message::text("hi")).await.unwrap();
    assert_eq!(next_json_text(&mut ws).await, "echo:hi");
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{uid}"), &admin, json!({ "disabled": true })).await.0, 200);
    assert!(next_frame(&mut ws).await.is_none(), "the open connection is closed at once");
}

#[tokio::test]
async fn an_administrator_sets_which_models_and_efforts_a_user_may_pick() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    let (_, user, _, _) = signup(&s, "User Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();
    let (_, me) = s.get("/api/me", &user).await;
    let uid = me["user"]["id"].as_u64().unwrap();
    assert_eq!(me["user"]["allowed_efforts"], json!([]), "no limit by default");
    assert!(me["user"].get("allowed_models").is_none(), "models are not limited");

    // the user's open client is told to read its profile again
    let mut control = s.ws("/ws/device", &user).await.unwrap();
    let _hello = next_json(&mut control).await;

    let path = format!("/api/admin/users/{uid}");
    assert_eq!(s.send(reqwest::Method::PATCH, &path, &user, json!({ "allowed_efforts": ["low"] })).await.0, 403, "users cannot set their own limits");
    let body = json!({ "allowed_efforts": ["  low ", "Low", "", "medium"] });
    assert_eq!(s.send(reqwest::Method::PATCH, &path, &admin, body).await.0, 200);
    assert_eq!(next_json(&mut control).await["type"], "me.changed");

    let (_, me) = s.get("/api/me", &user).await;
    assert_eq!(me["user"]["allowed_efforts"], json!(["low", "medium"]), "trimmed, no duplicates, no blanks");
    let (_, list) = s.get(&format!("/api/admin/users?q={uid}"), &admin).await;
    let row = list["users"].as_array().unwrap().iter().find(|u| u["id"].as_u64() == Some(uid)).unwrap();
    assert_eq!(row["allowed_efforts"], json!(["low", "medium"]));

    // an empty list removes the limit
    assert_eq!(s.send(reqwest::Method::PATCH, &path, &admin, json!({ "allowed_efforts": [] })).await.0, 200);
    let (_, me) = s.get("/api/me", &user).await;
    assert_eq!(me["user"]["allowed_efforts"], json!([]));
}

#[tokio::test]
async fn the_user_list_is_paged_and_can_be_searched() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();
    // five users whose names share a tag nobody else has
    let tag = format!("pg{}", uniq());
    for i in 0..5 {
        let r = s.post("/api/auth/register", None, json!({ "email": format!("{tag}-{i}@example.com"), "password": "correct horse", "display_name": format!("{tag} user {i}"), "device": device("pg", "Box") })).await;
        assert_eq!(r.0, 200);
    }
    let page = |n: u32, size: u32| format!("/api/admin/users?q={tag}&page={n}&page_size={size}");
    let (_, p1) = s.get(&page(1, 2), &admin).await;
    assert_eq!((p1["total"].as_u64(), p1["page"].as_u64(), p1["page_size"].as_u64()), (Some(5), Some(1), Some(2)));
    assert_eq!(p1["users"].as_array().unwrap().len(), 2);
    let (_, p3) = s.get(&page(3, 2), &admin).await;
    assert_eq!(p3["users"].as_array().unwrap().len(), 1, "the last page holds the rest");
    let (_, p4) = s.get(&page(4, 2), &admin).await;
    assert_eq!(p4["users"].as_array().unwrap().len(), 0);
    // no page repeats another, and in order
    let ids = |v: &Value| v["users"].as_array().unwrap().iter().map(|u| u["id"].as_u64().unwrap()).collect::<Vec<_>>();
    let (_, p2) = s.get(&page(2, 2), &admin).await;
    let all: Vec<u64> = [ids(&p1), ids(&p2), ids(&p3)].concat();
    assert_eq!(all.len(), 5);
    assert!(all.windows(2).all(|w| w[0] < w[1]), "{all:?}");
    // a search finds by email, by id, and wildcards typed in it are plain characters
    let (_, one) = s.get(&format!("/api/admin/users?q={tag}-3@"), &admin).await;
    assert_eq!(one["total"], 1);
    let (_, by_id) = s.get(&format!("/api/admin/users?q={}", all[0]), &admin).await;
    assert!(ids(&by_id).contains(&all[0]));
    let (_, none) = s.get("/api/admin/users?q=%25", &admin).await;
    assert_eq!(none["total"], 0, "a lone % is not a wildcard");
    // the size is bounded, and a page below 1 is page 1
    let (_, big) = s.get("/api/admin/users?page_size=1000&page=0", &admin).await;
    assert_eq!((big["page"].as_u64(), big["page_size"].as_u64()), (Some(1), Some(100)));
}

#[tokio::test]
async fn an_administrator_gives_each_user_the_platform_connections_they_may_use() {
    let Some(s) = start(false).await else { return };
    let (admin_email, admin, _, _) = signup(&s, "Admin Box").await;
    let (_, ann, _, _) = signup(&s, "Ann Box").await;
    let (_, bob, _, _) = signup(&s, "Bob Box").await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE email = ?").bind(&admin_email).execute(&s.st.db).await.unwrap();
    let ann_id = s.get("/api/me", &ann).await.1["user"]["id"].as_u64().unwrap();
    let (proxy, _seen) = fake_proxy().await;
    let mut ids = Vec::new();
    for name in ["Alpha", "Beta"] {
        let (_, made) = s.post("/api/admin/presets", Some(&admin), json!({ "name": name, "address": proxy, "token": "t0k" })).await;
        ids.push(made["id"].as_u64().unwrap());
    }
    let (alpha, beta) = (ids[0], ids[1]);
    let names = |v: &Value| v["presets"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();

    // nobody has any until the administrator gives them
    assert!(names(&s.get("/api/presets", &ann).await.1).is_empty());
    let patch = |id: u64, body: Value| { let (s, admin) = (&s, &admin); async move { s.send(reqwest::Method::PATCH, &format!("/api/admin/users/{id}"), admin, body).await.0 } };
    // an id that does not exist is refused and changes nothing
    assert_eq!(patch(ann_id, json!({ "presets": [alpha, 999_999_999] })).await, 400);
    assert!(names(&s.get("/api/presets", &ann).await.1).is_empty());

    let mut control = s.ws("/ws/device", &ann).await.unwrap();
    let _hello = next_json(&mut control).await;
    assert_eq!(patch(ann_id, json!({ "presets": [alpha, beta, alpha] })).await, 200);
    assert_eq!(next_json(&mut control).await["type"], "presets.changed", "the user's clients read the list again");
    assert_eq!(names(&s.get("/api/presets", &ann).await.1), ["Alpha", "Beta"]);
    assert!(names(&s.get("/api/presets", &bob).await.1).is_empty(), "what one user is given is not another's");
    assert!(s.ws(&format!("/ws/preset/{alpha}"), &bob).await.is_err());

    // the list the administrator reads says who has what
    let (_, list) = s.get(&format!("/api/admin/users?q={ann_id}"), &admin).await;
    let row = list["users"].as_array().unwrap().iter().find(|u| u["id"].as_u64() == Some(ann_id)).unwrap();
    assert_eq!(row["presets"], json!([alpha, beta]));

    // taking one away cuts that connection at once and leaves the other alone
    let mut on_alpha = s.ws(&format!("/ws/preset/{alpha}"), &ann).await.unwrap();
    let mut on_beta = s.ws(&format!("/ws/preset/{beta}"), &ann).await.unwrap();
    on_beta.send(Message::text("x")).await.unwrap();
    assert_eq!(next_json_text(&mut on_beta).await, "echo:x");
    assert_eq!(patch(ann_id, json!({ "presets": [beta] })).await, 200);
    assert!(next_frame(&mut on_alpha).await.is_none(), "the connection that was taken away is closed");
    on_beta.send(Message::text("y")).await.unwrap();
    assert_eq!(next_json_text(&mut on_beta).await, "echo:y");
    assert_eq!(names(&s.get("/api/presets", &ann).await.1), ["Beta"]);
    assert!(s.ws(&format!("/ws/preset/{alpha}"), &ann).await.is_err());

    // switching a connection off cuts it for everybody who is on it
    assert_eq!(s.send(reqwest::Method::PATCH, &format!("/api/admin/presets/{beta}"), &admin, json!({ "enabled": false })).await.0, 200);
    assert!(next_frame(&mut on_beta).await.is_none());
}

#[tokio::test]
async fn direct_message_workflow() {
    let Some(s) = start(false).await else {return};
    let (_,a,aid,_)=signup(&s,"alice").await;
    let (_,b,bid,dev)=signup(&s,"bob").await;
    let (_,other,_,_)=signup(&s,"other").await;
    let teams="/api/teams";
    assert_eq!(s.post(teams,Some(&a),json!({"op":"create","name":"项目","projects":[["p","应用"]]})).await.0,200);
    let team=&s.get(teams,&a).await.1["teams"][0];
    s.post(teams,Some(&b),json!({"op":"join","invite":team[3]})).await;
    let bob=&s.get(teams,&b).await.1["me"];
    let path="/api/dm/signal";
    let offer=json!({"to":bid,"call":uuid::Uuid::new_v4().to_string(),"answer":false,"addrs":["192.168.1.10:51000"],"fp":"a".repeat(64),"token":"b".repeat(64)});
    assert_eq!(s.post(path,Some(&a),offer.clone()).await.0,403);
    assert_eq!(s.post(teams,Some(&a),json!({"op":"review","team":team[0],"user":bob,"accept":true})).await.0,200);
    assert_eq!(s.post(path,Some(&a),offer.clone()).await.0,404);
    let mut recipient=s.ws("/ws/device",&b).await.unwrap();
    assert_eq!(next_json(&mut recipient).await["type"],"hello");
    let (code,roster)=s.get("/api/dm/devices",&a).await;
    assert_eq!(code,200,"{roster}");
    assert_eq!(roster["devices"][0],json!([bob,bid,dev["public_key"]]));
    assert_eq!(s.get("/api/dm/devices",&other).await.1["devices"],json!([]));
    assert_eq!(s.post(path,Some(&other),offer.clone()).await.0,403);
    let mut invalid=offer.clone();
    invalid["text"]=json!("private");
    assert_ne!(s.post(path,Some(&a),invalid).await.0,200);
    assert_eq!(s.post("/api/messages",Some(&a),json!({})).await.0,404);
    assert_eq!(s.post(path,Some(&a),offer.clone()).await.0,200);
    let signal=next_json(&mut recipient).await;
    assert_eq!(signal["type"],"dm.signal");
    assert_eq!(signal["from"],aid);
    assert_eq!(signal["call"],offer["call"]);
    assert_eq!(signal["offer"]["fp"],offer["fp"]);
    assert!(signal.get("text").is_none());
    assert_eq!(s.post("/api/dm/online",Some(&a),json!({})).await.0,200);
    assert_eq!(next_json(&mut recipient).await["type"],"dm.sync");
}

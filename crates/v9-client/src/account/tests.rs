use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;

use super::*;

/// One canned answer of the fake platform. `times` limits how often it is given (then the next
/// route for the same request, if any, takes over).
struct Route {
    request: &'static str,
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    times: Option<usize>,
}

fn json_route(request: &'static str, status: u16, body: Value) -> Route {
    Route { request, status, content_type: "application/json", body: body.to_string().into_bytes(), times: None }
}

impl Route {
    fn times(mut self, n: usize) -> Route {
        self.times = Some(n);
        self
    }
}

/// A platform on localhost that answers from `routes` and records every request as `METHOD /path\nbody`.
struct Fake {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn start(routes: Vec<Route>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let routes = Arc::new(Mutex::new(routes));
        let seen = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let (routes, seen) = (routes.clone(), seen.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let request = line.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                    let mut length = 0;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; length];
                    let _ = reader.read_exact(&mut body);
                    seen.lock().unwrap().push(format!("{request}\n{}", String::from_utf8_lossy(&body)));
                    let (status, content_type, payload) = {
                        let mut routes = routes.lock().unwrap();
                        match routes.iter_mut().find(|r| r.request == request && r.times != Some(0)) {
                            Some(r) => {
                                if let Some(n) = r.times.as_mut() {
                                    *n -= 1;
                                }
                                (r.status, r.content_type, r.body.clone())
                            }
                            None => (404, "application/json", b"{}".to_vec()),
                        }
                    };
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&payload);
                });
            }
        });
        Fake { base, log }
    }

    fn requests(&self, prefix: &str) -> Vec<String> {
        self.log.lock().unwrap().iter().filter(|r| r.starts_with(prefix)).cloned().collect()
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("v9-account-{name}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("account.json")
}

fn load(path: &Path, base: &str) -> Account {
    Account::load_from(path.to_path_buf(), base.to_string(), Arc::new(|| {}))
}

/// Polls until `done` holds (the threads answer within milliseconds).
fn wait(acc: &mut Account, done: impl Fn(&Account) -> bool) {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        acc.poll();
        if done(acc) {
            return;
        }
        assert!(Instant::now() < until, "timed out waiting; error: {:?}, busy: {:?}", acc.error(), acc.busy());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn signed_reply(name: &str, avatar: Option<&str>) -> Value {
    json!({
        "token": "v9p_secret-token",
        "expires_at": "2027-01-01T00:00:00.000Z",
        "user": { "id": 7, "email": "me@example.com", "email_verified": true, "display_name": name, "avatar_url": avatar, "has_password": true, "providers": ["github"] },
        "device": { "id": "dev-1", "name": "x" },
    })
}

fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A platform where the browser sign-in finishes at the first poll with `reply` (a sign-in answer).
fn oauth_routes(reply: Value) -> Vec<Route> {
    let mut ok = reply;
    ok["status"] = json!("ok");
    vec![
        json_route("POST /api/auth/oauth/start", 200, json!({ "login_id": "L1", "url": "https://github.com/login/oauth/authorize?x=1", "expires_in": 600 })),
        json_route("POST /api/auth/oauth/poll", 200, ok),
    ]
}

fn sign_in(acc: &mut Account) {
    acc.sign_in_browser(Provider::GitHub);
    wait(acc, |a| a.is_signed_in());
}

#[test]
fn browser_sign_in_waits_for_the_user_binds_this_computer_and_is_remembered() {
    let mut ok = signed_reply("Octo", None);
    ok["status"] = json!("ok");
    let fake = Fake::start(vec![
        json_route("POST /api/auth/oauth/start", 200, json!({ "login_id": "L1", "url": "https://github.com/login/oauth/authorize?x=1", "expires_in": 600 })),
        json_route("POST /api/auth/oauth/poll", 200, json!({ "status": "pending" })).times(1),
        json_route("POST /api/auth/oauth/poll", 200, ok),
    ]);
    let path = scratch("browser");
    let mut acc = load(&path, &fake.base);
    assert_eq!(acc.face(), Face::SignIn);

    acc.sign_in_browser(Provider::GitHub);
    assert_eq!(acc.busy(), Busy::Browser(Provider::GitHub));
    wait(&mut acc, |a| a.open_url.is_some());
    assert_eq!(acc.take_open_url().as_deref(), Some("https://github.com/login/oauth/authorize?x=1"));
    assert_eq!(acc.take_open_url(), None, "the page is opened once");
    wait(&mut acc, |a| a.is_signed_in());
    assert_eq!(acc.busy(), Busy::Idle);
    assert_eq!(acc.user().unwrap().display_name, "Octo");
    assert_eq!(acc.face(), Face::Default, "signed in, no picture: the default face");

    // the device is bound when the sign-in is collected: this computer, with a key the platform accepts
    let polls = fake.requests("POST /api/auth/oauth/poll");
    assert!(polls.len() >= 2);
    let sent: Value = serde_json::from_str(polls[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(sent["login_id"], "L1");
    assert_eq!(sent["device"]["kind"], "client");
    assert_eq!(sent["device"]["platform"], std::env::consts::OS);
    assert_eq!(sent["device"]["app_version"], env!("CARGO_PKG_VERSION"));
    assert!(sent["device"]["client_key"].as_str().unwrap().len() >= 8, "the platform needs 8 to 64 characters");
    assert!(!sent["device"]["name"].as_str().unwrap().is_empty());

    // saved for the next start, readable by the owner only
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let again = load(&path, &fake.base);
    assert!(again.is_signed_in());
    assert_eq!(again.user().unwrap().email.as_deref(), Some("me@example.com"));
    assert_eq!(again.saved.client_key, acc.saved.client_key, "the same computer is the same device next time");
}

#[test]
fn a_refused_sign_in_says_why_and_stays_signed_out() {
    let fake = Fake::start(vec![
        json_route("POST /api/auth/oauth/start", 501, json!({ "error": "provider_disabled", "message": "google sign-in is not configured on this platform" })).times(1),
        json_route("POST /api/auth/oauth/start", 429, json!({ "error": "rate_limited", "message": "too many requests" })),
    ]);
    let mut acc = load(&scratch("refused"), &fake.base);

    acc.sign_in_browser(Provider::Google);
    wait(&mut acc, |a| a.error() == Some(tr("This sign-in method is not set up on the platform")));
    assert!(!acc.is_signed_in());
    assert_eq!(acc.busy(), Busy::Idle);

    // the next attempt clears the old complaint, and gets the next answer
    acc.sign_in_browser(Provider::Google);
    assert_eq!(acc.error(), None);
    wait(&mut acc, |a| a.error() == Some(tr("Too many attempts. Try again in a few minutes.")));
}

#[test]
fn an_unreachable_platform_is_reported_not_hung() {
    // nothing listens here
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut acc = load(&scratch("down"), &format!("http://127.0.0.1:{port}"));
    acc.sign_in_browser(Provider::GitHub);
    wait(&mut acc, |a| a.error().is_some());
    assert_eq!(acc.error(), Some(tr("Cannot reach the platform")));
}

#[test]
fn browser_sign_in_reports_the_providers_failure() {
    let fake = Fake::start(vec![
        json_route("POST /api/auth/oauth/start", 200, json!({ "login_id": "L2", "url": "https://accounts.google.com/x" })),
        json_route("POST /api/auth/oauth/poll", 200, json!({ "status": "error", "message": "google refused the sign-in" })),
    ]);
    let mut acc = load(&scratch("browser-fail"), &fake.base);
    acc.sign_in_browser(Provider::Google);
    wait(&mut acc, |a| a.error().is_some());
    assert_eq!(acc.error(), Some("google refused the sign-in"));
    assert_eq!(acc.busy(), Busy::Idle);
}

#[test]
fn cancelling_stops_the_browser_sign_in_and_drops_its_late_answer() {
    let fake = Fake::start(vec![
        json_route("POST /api/auth/oauth/start", 200, json!({ "login_id": "L3", "url": "https://github.com/x" })),
        json_route("POST /api/auth/oauth/poll", 200, json!({ "status": "pending" })),
    ]);
    let mut acc = load(&scratch("cancel"), &fake.base);
    acc.sign_in_browser(Provider::GitHub);
    wait(&mut acc, |a| a.open_url.is_some());
    acc.cancel();
    assert_eq!(acc.busy(), Busy::Idle);
    std::thread::sleep(POLL_EVERY * 2 + Duration::from_millis(300));
    acc.poll();
    let polls = fake.requests("POST /api/auth/oauth/poll").len();
    assert!(polls <= 1, "polling stopped after the cancel, got {polls}");
    assert!(!acc.is_signed_in() && acc.error().is_none());
}

#[test]
fn signing_out_forgets_everything_and_tells_the_platform() {
    let mut routes = oauth_routes(signed_reply("Jack", None));
    routes.push(json_route("POST /api/auth/logout", 200, json!({ "ok": true })));
    let fake = Fake::start(routes);
    let path = scratch("logout");
    let mut acc = load(&path, &fake.base);
    sign_in(&mut acc);
    let key = acc.saved.client_key.clone();

    acc.sign_out();
    assert!(!acc.is_signed_in() && acc.user().is_none());
    assert_eq!(acc.face(), Face::SignIn);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("v9p_secret-token"), "the token is gone from the file");
    assert!(saved.contains(&key), "the device key stays, so signing in again is the same device");

    let until = Instant::now() + Duration::from_secs(5);
    while fake.requests("POST /api/auth/logout").is_empty() {
        assert!(Instant::now() < until, "the platform was never told");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_token_the_platform_rejects_signs_out_but_offline_keeps_it() {
    let path = scratch("expired");
    let saved = Saved { client_key: "v9-key-123456".into(), token: "v9p_old".into(), device_id: "d".into(), user: Some(User { id: 1, display_name: "Jack".into(), ..Default::default() }), avatar_cached_for: String::new(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

    // offline: nothing is learned, the user stays signed in
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut offline = load(&path, &format!("http://127.0.0.1:{port}"));
    std::thread::sleep(Duration::from_millis(400));
    offline.poll();
    assert!(offline.is_signed_in(), "no network is not a reason to sign out");

    // the platform says 401: signed out, with the reason
    let fake = Fake::start(vec![json_route("GET /api/me", 401, json!({ "error": "unauthorized" }))]);
    let mut acc = load(&path, &fake.base);
    assert!(acc.is_signed_in());
    wait(&mut acc, |a| !a.is_signed_in());
    assert_eq!(acc.error(), Some(tr("Your sign-in expired. Please sign in again.")));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("v9p_old"));
}

#[test]
fn a_valid_token_refreshes_the_profile() {
    let path = scratch("refresh");
    let saved = Saved { client_key: "v9-key-123456".into(), token: "v9p_ok".into(), device_id: "d".into(), user: Some(User { id: 1, display_name: "Old Name".into(), ..Default::default() }), avatar_cached_for: String::new(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let fake = Fake::start(vec![json_route("GET /api/me", 200, json!({ "user": { "id": 1, "display_name": "New Name", "email": "a@b.co", "providers": ["google"] }, "device": null }))]);
    let mut acc = load(&path, &fake.base);
    wait(&mut acc, |a| a.user().is_some_and(|u| u.display_name == "New Name"));
    assert_eq!(acc.user().unwrap().providers, vec!["google".to_string()]);
}

#[test]
fn gravatar_survives_logout_and_failed_refresh() {
    let path = scratch("gravatar");
    let url = "https://www.gravatar.com/avatar/abc?s=192&d=404";
    let file = gravatar_file(&path, url);
    let bytes = png(100, 100, [200, 30, 30, 255]);
    let platform = Fake::start(vec![json_route("PUT /api/me/gravatar", 204, Value::Null)]);
    load_gravatar(&file, None, &platform.base, "token", url, || Some(bytes.clone()), |_| {});
    let uploads = platform.requests("PUT /api/me/gravatar");
    assert_eq!(uploads.len(), 1);
    let picture: Value = serde_json::from_str(uploads[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(picture["url"], url);
    let remote = Fake::start(vec![json_route("GET /api/me/gravatar", 200, picture)]);
    let other = gravatar_file(&scratch("second-device"), url);
    load_gravatar(&other, None, &remote.base, "other-token", url, || None, |a| {
        assert_eq!(&a.rgba[..4], &[200, 30, 30, 255]);
    });
    let restored = decode_avatar(&std::fs::read(other).unwrap()).unwrap();
    assert_eq!(&restored.rgba[..4], &[200, 30, 30, 255]);
    assert!(remote.requests("PUT /api/me/gravatar").is_empty());
    let mut acc = load(&path, "http://127.0.0.1:0");
    acc.pretend_signed_in("Jack", None);
    acc.sign_out();
    assert!(acc.avatar().is_none());
    assert!(!gravatar_file(&path, "https://www.gravatar.com/avatar/def").exists());

    let shown = std::cell::Cell::new(0);
    for response in [None, Some(vec![0])] {
        load_gravatar(&file, None, &remote.base, "token", url, || response, |avatar| {
            assert_eq!(&avatar.rgba[..4], &[200, 30, 30, 255]);
            shown.set(shown.get() + 1);
        });
    }
    assert_eq!(shown.get(), 2);
    assert_eq!(std::fs::read(file).unwrap(), bytes);
}

#[test]
fn the_avatar_is_downloaded_cut_square_and_then_kept_for_offline_starts() {
    let pictures = Fake::start(vec![Route { request: "GET /pic.png", status: 200, content_type: "image/png", body: png(200, 100, [200, 30, 30, 255]), times: None }]);
    let url = format!("{}/pic.png", pictures.base);
    // a platform that names the picture in the user's profile
    let platform = Fake::start(oauth_routes(signed_reply("Jack", Some(&url))));
    let path = scratch("avatar");
    let mut acc = load(&path, &platform.base);
    acc.sign_in_browser(Provider::GitHub);
    wait(&mut acc, |a| a.avatar().is_some());

    let (_, avatar) = acc.avatar().unwrap();
    assert_eq!(avatar.size, [96, 96], "a square, whatever the picture's shape");
    assert_eq!(avatar.rgba.len(), 96 * 96 * 4);
    assert_eq!(&avatar.rgba[..4], &[200, 30, 30, 255], "the picture's own colours");
    assert_eq!(acc.face(), Face::Avatar);

    // next start, platform and picture host both down: the cached picture is used
    wait(&mut acc, |a| a.saved.avatar_cached_for == url);
    let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut next = load(&path, &format!("http://127.0.0.1:{dead}"));
    wait(&mut next, |a| a.avatar().is_some());
    assert_eq!(next.face(), Face::Avatar);

    // signing out removes the picture
    next.sign_out();
    assert!(next.avatar().is_none());
    assert_eq!(next.face(), Face::SignIn);
}

#[test]
fn a_page_that_is_not_a_picture_leaves_the_default_face() {
    // a Gravatar address of someone without a Gravatar answers 404: the same outcome
    let fake = Fake::start(vec![Route { request: "GET /pic.png", status: 200, content_type: "text/html", body: b"<html>not an image</html>".to_vec(), times: None }]);
    let url = format!("{}/pic.png", fake.base);
    let platform = Fake::start(oauth_routes(signed_reply("Jack", Some(&url))));
    let mut acc = load(&scratch("badpic"), &platform.base);
    sign_in(&mut acc);
    let until = Instant::now() + Duration::from_secs(5);
    while fake.requests("GET /pic.png").is_empty() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    acc.poll();
    assert_eq!(acc.face(), Face::Default);

    let missing = Fake::start(vec![]);
    let platform = Fake::start(oauth_routes(signed_reply("Jack", Some(&format!("{}/none.png", missing.base)))));
    let mut acc = load(&scratch("nopic"), &platform.base);
    sign_in(&mut acc);
    std::thread::sleep(Duration::from_millis(300));
    acc.poll();
    assert_eq!(acc.face(), Face::Default, "a 404 picture leaves the default");
}

#[test]
fn the_account_file_is_per_state_file() {
    assert_eq!(path_for(Path::new("/home/a/.v9/state.json")), PathBuf::from("/home/a/.v9/account.json"));
    assert_eq!(path_for(Path::new("/tmp/v9-chat-1-x.json")), PathBuf::from("/tmp/v9-chat-1-x.account.json"));
}

// ------------------------------------------------------------ the link to the platform

/// A platform's `/ws/device` on localhost. Each upgraded connection gets the next entry of `script`:
/// the messages to send, and whether to hold the connection open afterwards (else it is closed).
/// Connections past the script are held open. `reject`: every upgrade is refused with 401.
struct FakeSocket {
    base: String,
    upgrades: Arc<AtomicU64>,
    closed_by_client: Arc<AtomicU64>,
    auth: Arc<Mutex<Vec<String>>>,
}

fn fake_socket(script: Vec<(Vec<Value>, bool)>, reject: bool) -> FakeSocket {
    let std_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std_listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", std_listener.local_addr().unwrap());
    let fake = FakeSocket { base, upgrades: Arc::default(), closed_by_client: Arc::default(), auth: Arc::default() };
    let (upgrades, closed, auth) = (fake.upgrades.clone(), fake.closed_by_client.clone(), fake.auth.clone());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            use futures_util::{SinkExt, StreamExt};
            let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
            let script = Arc::new(script);
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let (script, upgrades, closed, auth) = (script.clone(), upgrades.clone(), closed.clone(), auth.clone());
                tokio::spawn(async move {
                    let seen = auth.clone();
                    let check = move |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        seen.lock().unwrap().push(request.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
                        if reject {
                            Err(ureq::http::Response::builder().status(401).body(None).unwrap())
                        } else {
                            Ok(response)
                        }
                    };
                    // a plain HTTP request (the token check) is not an upgrade: it simply fails here
                    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, check).await else { return };
                    let n = upgrades.fetch_add(1, Ordering::SeqCst) as usize;
                    let (messages, keep) = script.get(n).cloned().unwrap_or((vec![], true));
                    for message in messages {
                        let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(message.to_string())).await;
                    }
                    if !keep {
                        let _ = socket.close(None).await;
                        return;
                    }
                    while let Some(Ok(message)) = socket.next().await {
                        if message.is_close() {
                            break;
                        }
                    }
                    closed.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
    });
    fake
}

fn hello() -> Value {
    json!({ "type": "hello", "device_id": "dev-1", "devices": [
        { "id": "dev-1", "name": "jack", "platform": "macos", "app_version": "0.0.17", "kind": "client", "allow_remote": true, "online": true },
        { "id": "dev-2", "name": "Office PC", "platform": "windows", "app_version": "0.0.17", "kind": "client", "allow_remote": true, "online": false },
    ] })
}

fn signed_in_file(token: &str) -> PathBuf {
    let path = scratch("link");
    let saved = Saved { client_key: "v9-key-123456".into(), token: token.into(), device_id: "dev-1".into(), user: Some(User { id: 1, display_name: "Jack".into(), ..Default::default() }), avatar_cached_for: String::new(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    path
}

#[test]
fn a_signed_in_computer_goes_online_and_follows_the_platforms_presence() {
    let platform = fake_socket(vec![(vec![hello(), json!({ "type": "presence", "device_id": "dev-2", "online": true })], true)], false);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    assert!(!acc.is_online(), "not before the platform has accepted the connection");
    wait(&mut acc, |a| a.is_online());
    wait(&mut acc, |a| a.devices().len() == 2 && a.devices().iter().all(|d| d.online));
    assert_eq!(platform.auth.lock().unwrap()[0], "Bearer v9p_ok", "the token goes in the Authorization header");
    assert_eq!(acc.device_id(), "dev-1");
    let office = acc.devices().iter().find(|d| d.id == "dev-2").unwrap();
    assert_eq!((office.name.as_str(), office.platform.as_str(), office.kind.as_str()), ("Office PC", "windows", "client"));

}

#[test]
fn presence_changes_are_applied_to_the_list() {
    let platform = fake_socket(
        vec![(vec![hello(), json!({ "type": "presence", "device_id": "dev-2", "online": true }), json!({ "type": "presence", "device_id": "dev-2", "online": false }), json!({ "type": "nonsense" })], true)],
        false,
    );
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    // the last word on dev-2 is "offline"; the unknown message did no harm
    wait(&mut acc, |a| a.is_online() && a.devices().len() == 2);
    std::thread::sleep(Duration::from_millis(300));
    acc.poll();
    assert!(acc.devices().iter().find(|d| d.id == "dev-2").is_some_and(|d| !d.online));
    assert!(acc.devices().iter().find(|d| d.id == "dev-1").is_some_and(|d| d.online));
}

#[test]
fn a_dropped_connection_is_opened_again() {
    let platform = fake_socket(vec![(vec![hello()], false), (vec![hello()], true)], false);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    wait(&mut acc, |a| a.is_online());
    // the platform hung up on the first; after the short wait the second one is made
    let until = Instant::now() + Duration::from_secs(10);
    while platform.upgrades.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < until, "never reconnected");
        acc.poll();
        std::thread::sleep(Duration::from_millis(20));
    }
    wait(&mut acc, |a| a.is_online());
    assert_eq!(platform.upgrades.load(Ordering::SeqCst), 2);
}

#[test]
fn a_token_refused_on_the_connection_signs_out() {
    let platform = fake_socket(vec![], true);
    let mut acc = load(&signed_in_file("v9p_dead"), &platform.base);
    wait(&mut acc, |a| !a.is_signed_in());
    assert_eq!(acc.error(), Some(tr("Your sign-in expired. Please sign in again.")));
    assert!(!acc.is_online() && acc.devices().is_empty());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(platform.auth.lock().unwrap().len(), 1, "no retries with a token the platform refused");
}

#[test]
fn signing_out_closes_the_connection_and_stops_retrying() {
    let platform = fake_socket(vec![(vec![hello()], true)], false);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    wait(&mut acc, |a| a.is_online());
    acc.sign_out();
    assert!(!acc.is_online() && acc.devices().is_empty(), "nothing of the old sign-in is kept");
    let until = Instant::now() + Duration::from_secs(5);
    while platform.closed_by_client.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < until, "the connection stayed open");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(platform.upgrades.load(Ordering::SeqCst), 1, "no new connection after signing out");
}

#[test]
fn dropping_the_account_closes_the_connection() {
    let platform = fake_socket(vec![(vec![hello()], true)], false);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    wait(&mut acc, |a| a.is_online());
    drop(acc);
    let until = Instant::now() + Duration::from_secs(5);
    while platform.closed_by_client.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < until, "the connection stayed open");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A computer that signs in with the browser connects to the platform by itself, with the new token.
#[test]
fn a_new_sign_in_opens_the_connection_without_being_asked() {
    // one fake for both: the sign-in over HTTP, and the attempt to open `/ws/device` (which it does not serve)
    let platform = Fake::start(oauth_routes(signed_reply("Jack", None)));
    let mut acc = load(&scratch("signin-link"), &platform.base);
    assert!(platform.requests("GET /ws/device").is_empty(), "nothing before signing in");
    sign_in(&mut acc);
    let until = Instant::now() + Duration::from_secs(5);
    while platform.requests("GET /ws/device").is_empty() {
        assert!(Instant::now() < until, "the connection was never tried");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ----------------------------------------------------------------- keys and pins

#[test]
fn the_device_key_is_made_once_and_kept() {
    let path = scratch("identity");
    let first = load(&path, "http://127.0.0.1:1");
    let key = first.identity().public.clone();
    assert!(first.identity().is_valid());
    // saved at once, owner-only, and the same next start
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(load(&path, "http://127.0.0.1:1").identity().public, key);
    // a damaged key is replaced, not used
    let mut saved: Saved = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    saved.identity.as_mut().unwrap().public = "broken".into();
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let repaired = load(&path, "http://127.0.0.1:1");
    assert!(repaired.identity().is_valid() && repaired.identity().public != "broken");
}

#[test]
fn signing_in_tells_the_platform_this_devices_key() {
    let platform = Fake::start(oauth_routes(signed_reply("Jack", None)));
    let mut acc = load(&scratch("key-at-sign-in"), &platform.base);
    sign_in(&mut acc);
    let polls = platform.requests("POST /api/auth/oauth/poll");
    let sent: Value = serde_json::from_str(polls[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(sent["device"]["public_key"], acc.identity().public.as_str());
}

#[test]
fn an_older_sign_in_gets_its_key_registered_at_start() {
    let path = signed_in_file("v9p_ok");
    // the platform knows this device without a key
    let platform = Fake::start(vec![
        json_route("GET /api/me", 200, json!({ "user": { "id": 1, "display_name": "Jack" }, "device": { "id": "dev-1", "public_key": null } })),
        json_route("PATCH /api/devices/dev-1", 200, json!({})),
    ]);
    let acc = load(&path, &platform.base);
    let until = Instant::now() + Duration::from_secs(5);
    while platform.requests("PATCH /api/devices/dev-1").is_empty() {
        assert!(Instant::now() < until, "the key was never registered");
        std::thread::sleep(Duration::from_millis(20));
    }
    let sent: Value = serde_json::from_str(platform.requests("PATCH /api/devices/dev-1")[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(sent["public_key"], acc.identity().public.as_str());

    // when the platform already has it, nothing is sent
    let known = Fake::start(vec![json_route("GET /api/me", 200, json!({ "user": { "id": 1, "display_name": "Jack" }, "device": { "id": "dev-1", "public_key": acc.identity().public, "app_version": env!("CARGO_PKG_VERSION") } }))]);
    let _again = load(&path, &known.base);
    std::thread::sleep(Duration::from_millis(600));
    assert!(known.requests("PATCH").is_empty());
}

#[test]
fn an_updated_app_tells_the_platform_its_new_version() {
    let path = signed_in_file("v9p_ok");
    let platform = Fake::start(vec![
        json_route("GET /api/me", 200, json!({ "user": { "id": 1, "display_name": "Jack" }, "device": { "id": "dev-1", "public_key": null, "app_version": "0.0.1" } })),
        json_route("PATCH /api/devices/dev-1", 200, json!({})),
    ]);
    let _acc = load(&path, &platform.base);
    let until = Instant::now() + Duration::from_secs(5);
    while platform.requests("PATCH /api/devices/dev-1").is_empty() {
        assert!(Instant::now() < until, "the version was never sent");
        std::thread::sleep(Duration::from_millis(20));
    }
    let sent: Value = serde_json::from_str(platform.requests("PATCH /api/devices/dev-1")[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(sent["app_version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn pinned_devices_are_remembered_and_a_changed_key_is_noticed() {
    let path = scratch("pins");
    let mut acc = load(&path, "http://127.0.0.1:1");
    assert_eq!(acc.trust("dev-2", "KEY-A"), Trust::Unknown);
    acc.pin("dev-2", "Office PC", "KEY-A");
    assert_eq!(acc.trust("dev-2", "KEY-A"), Trust::Pinned { always_allow: false });
    assert_eq!(acc.trust("dev-2", "KEY-B"), Trust::Changed, "the platform lists another key than the one that was compared");
    assert_eq!(acc.trust("dev-3", "KEY-A"), Trust::Unknown, "pins are per device");

    acc.set_always_allow("dev-2", true);
    assert_eq!(acc.trust("dev-2", "KEY-A"), Trust::Pinned { always_allow: true });
    // remembered across starts
    assert_eq!(load(&path, "http://127.0.0.1:1").trust("dev-2", "KEY-A"), Trust::Pinned { always_allow: true });

    // comparing a new key pins it, and "always allow" does not carry over to a key nobody has accepted
    acc.pin("dev-2", "Office PC", "KEY-B");
    assert_eq!(acc.trust("dev-2", "KEY-B"), Trust::Pinned { always_allow: false });

    acc.forget_peer("dev-2");
    assert_eq!(acc.trust("dev-2", "KEY-B"), Trust::Unknown);

    // signing out drops the pins (they belong to that account) but keeps the device's own key
    acc.pin("dev-9", "x", "K");
    let key = acc.identity().public.clone();
    acc.sign_out();
    assert_eq!(acc.trust("dev-9", "K"), Trust::Unknown);
    assert_eq!(acc.identity().public, key);
}

// -------------------------------------------------------------------- phone

#[test]
fn a_code_is_asked_for_once_and_the_wait_is_kept() {
    let platform = Fake::start(vec![json_route("POST /api/auth/phone/send", 200, json!({ "ok": true, "cooldown": 60, "expires_in": 300 }))]);
    let mut acc = load(&scratch("code"), &platform.base);
    assert_eq!(acc.code_wait(), None);
    acc.send_phone_code("  138 0013 8000 ");
    assert!(acc.is_sending_code());
    acc.send_phone_code("138 0013 8000"); // pressed twice: one request
    wait(&mut acc, |a| a.code_wait().is_some());
    assert!(!acc.is_sending_code());
    let (phone, seconds) = acc.code_wait().unwrap();
    assert_eq!(phone, "138 0013 8000");
    assert!((58..=60).contains(&seconds), "{seconds}");
    let sent = platform.requests("POST /api/auth/phone/send");
    assert_eq!(sent.len(), 1);
    let body: Value = serde_json::from_str(sent[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(body["phone"], "138 0013 8000", "trimmed, otherwise as typed: the platform reads the number");
    assert_eq!(acc.error(), None);
}

#[test]
fn a_refused_code_request_says_why() {
    let platform = Fake::start(vec![
        json_route("POST /api/auth/phone/send", 429, json!({ "error": "too_soon", "message": "a code was just sent; try again in 31 seconds" })).times(1),
        json_route("POST /api/auth/phone/send", 502, json!({ "error": "sms_failed", "message": "x" })).times(1),
        json_route("POST /api/auth/phone/send", 501, json!({ "error": "phone_disabled", "message": "x" })),
    ]);
    let mut acc = load(&scratch("code-refused"), &platform.base);
    for want in ["A code was just sent. Wait a minute before asking for another.", "The code could not be sent. Try again later.", "Signing in with a phone number is not set up on the platform"] {
        acc.send_phone_code("13800138000");
        wait(&mut acc, |a| !a.is_sending_code() && a.error().is_some());
        assert_eq!(acc.error(), Some(tr(want)));
        assert_eq!(acc.code_wait(), None, "no wait is started by a refusal");
        acc.cancel(); // clears nothing; the next ask clears the message
    }
}

#[test]
fn the_code_signs_in_binds_this_computer_and_shows_the_masked_number() {
    let mut reply = signed_reply("用户8000", None);
    reply["user"]["phone"] = json!("138****8000");
    reply["user"]["email"] = Value::Null;
    let platform = Fake::start(vec![json_route("POST /api/auth/phone/verify", 200, reply)]);
    let mut acc = load(&scratch("phone-in"), &platform.base);
    acc.sign_in_phone(" 13800138000 ", " 123456 ");
    assert_eq!(acc.busy(), Busy::Phone);
    wait(&mut acc, |a| a.is_signed_in());
    assert_eq!(acc.busy(), Busy::Idle);
    assert_eq!(acc.user().unwrap().phone.as_deref(), Some("138****8000"));
    assert_eq!(acc.user().unwrap().email, None);

    let sent: Value = serde_json::from_str(platform.requests("POST /api/auth/phone/verify")[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!((sent["phone"].as_str(), sent["code"].as_str()), (Some("13800138000"), Some("123456")));
    assert_eq!(sent["device"]["kind"], "client");
    assert_eq!(sent["device"]["public_key"], acc.identity().public.as_str(), "the key goes with the sign-in, as for the other ways");
}

#[test]
fn a_wrong_code_leaves_the_user_signed_out_with_a_reason() {
    let platform = Fake::start(vec![json_route("POST /api/auth/phone/verify", 400, json!({ "error": "code_invalid", "message": "x" }))]);
    let mut acc = load(&scratch("phone-wrong"), &platform.base);
    acc.sign_in_phone("13800138000", "000000");
    wait(&mut acc, |a| a.error().is_some());
    assert_eq!(acc.error(), Some(tr("The code is wrong or has expired")));
    assert!(!acc.is_signed_in());
    assert_eq!(acc.busy(), Busy::Idle, "the form is back for another try");
}

#[test]
fn signing_out_forgets_the_wait_for_a_code() {
    let mut acc = load(&scratch("phone-out"), "http://127.0.0.1:1");
    acc.pretend_code("13800138000", 50);
    assert!(acc.code_wait().is_some());
    acc.sign_out();
    assert_eq!(acc.code_wait(), None);
}

#[test]
fn a_signed_in_account_asks_for_a_code_to_bind_and_binds_it() {
    let mut reply = signed_reply("Jack", None);
    reply["user"]["phone"] = json!("138****8000");
    let platform = Fake::start(vec![
        json_route("POST /api/me/phone/send", 200, json!({ "ok": true, "cooldown": 60 })),
        json_route("POST /api/me/phone/verify", 200, json!({ "user": reply["user"] })),
        // what the signed-out ask would have used must stay unused
        json_route("POST /api/auth/phone/send", 200, json!({ "ok": true, "cooldown": 60 })),
    ]);
    let path = signed_in_file("v9p_ok");
    let mut acc = load(&path, &platform.base);
    acc.send_phone_code("13800138000");
    wait(&mut acc, |a| a.code_wait().is_some());
    assert!(platform.requests("POST /api/auth/phone/send").is_empty(), "signed in: the code is for binding, not for signing in");
    assert_eq!(platform.requests("POST /api/me/phone/send").len(), 1);

    acc.bind_phone(" 13800138000 ", " 123456 ");
    assert!(acc.is_updating_phone());
    wait(&mut acc, |a| !a.is_updating_phone());
    assert_eq!(acc.user().unwrap().phone.as_deref(), Some("138****8000"));
    assert_eq!(acc.code_wait(), None, "the code is used");
    let sent: Value = serde_json::from_str(platform.requests("POST /api/me/phone/verify")[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!((sent["phone"].as_str(), sent["code"].as_str()), (Some("13800138000"), Some("123456")));
    // the token goes with it
    assert!(std::fs::read_to_string(&path).unwrap().contains("138****8000"), "kept for the next start");
}

#[test]
fn removing_the_phone_number_and_the_reasons_it_may_not_work() {
    let platform = Fake::start(vec![
        json_route("DELETE /api/me/phone", 409, json!({ "error": "last_login_method", "message": "x" })).times(1),
        json_route("DELETE /api/me/phone", 200, json!({ "user": { "id": 1, "display_name": "Jack", "phone": null } })),
        json_route("POST /api/me/phone/verify", 409, json!({ "error": "phone_taken", "message": "x" })),
    ]);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    acc.pretend_phone("138****8000");
    acc.remove_phone();
    wait(&mut acc, |a| !a.is_updating_phone() && a.error().is_some());
    assert_eq!(acc.error(), Some(tr("It is the only way you can sign in, so it cannot be removed")));
    assert_eq!(acc.user().unwrap().phone.as_deref(), Some("138****8000"), "nothing changed");
    acc.remove_phone();
    wait(&mut acc, |a| !a.is_updating_phone() && a.user().is_some_and(|u| u.phone.is_none()));
    assert_eq!(acc.error(), None);

    acc.bind_phone("13900139000", "123456");
    wait(&mut acc, |a| !a.is_updating_phone() && a.error().is_some());
    assert_eq!(acc.error(), Some(tr("This phone number belongs to another account")));

    // signed out, there is nothing to bind to
    let mut out = load(&scratch("bind-out"), &platform.base);
    out.bind_phone("13900139000", "123456");
    assert!(!out.is_updating_phone());
}

#[test]
fn a_provider_is_added_to_the_signed_in_account_through_the_browser() {
    let mut bound = signed_reply("Jack", None);
    bound["user"]["providers"] = json!(["github", "google"]);
    let platform = Fake::start(vec![
        json_route("POST /api/me/identities/google/start", 200, json!({ "login_id": "B1", "url": "https://accounts.google.com/x", "expires_in": 600 })),
        json_route("POST /api/me/identities/poll", 200, json!({ "status": "pending" })).times(1),
        json_route("POST /api/me/identities/poll", 200, json!({ "status": "ok", "user": bound["user"] })),
    ]);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    acc.bind_provider(Provider::Google);
    assert_eq!(acc.busy(), Busy::Bind(Provider::Google));
    wait(&mut acc, |a| a.open_url.is_some());
    assert_eq!(acc.take_open_url().as_deref(), Some("https://accounts.google.com/x"));
    wait(&mut acc, |a| a.busy() == Busy::Idle);
    assert_eq!(acc.user().unwrap().providers, vec!["github".to_string(), "google".to_string()]);
    assert!(acc.is_signed_in() && acc.error().is_none());
    let started = platform.requests("POST /api/me/identities/google/start");
    assert_eq!(started.len(), 1);
    // it asked as the signed-in user, and the poll names the attempt
    let polled: Value = serde_json::from_str(platform.requests("POST /api/me/identities/poll")[0].split_once('\n').unwrap().1).unwrap();
    assert_eq!(polled["login_id"], "B1");
    assert!(platform.requests("POST /api/auth/oauth").is_empty(), "this is not a sign-in");
}

#[test]
fn adding_a_provider_says_why_it_failed_and_can_be_cancelled() {
    let platform = Fake::start(vec![
        json_route("POST /api/me/identities/github/start", 200, json!({ "login_id": "B2", "url": "https://github.com/x" })).times(1),
        json_route("POST /api/me/identities/poll", 200, json!({ "status": "error", "message": "这个 GitHub 账号已经绑定了另一个 V9 账号" })).times(1),
        json_route("POST /api/me/identities/github/start", 200, json!({ "login_id": "B3", "url": "https://github.com/y" })),
        json_route("POST /api/me/identities/poll", 200, json!({ "status": "pending" })),
    ]);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    acc.bind_provider(Provider::GitHub);
    wait(&mut acc, |a| a.error().is_some());
    assert_eq!(acc.error(), Some("这个 GitHub 账号已经绑定了另一个 V9 账号"), "the platform's own words");
    assert_eq!(acc.busy(), Busy::Idle);
    assert!(acc.user().unwrap().providers.is_empty());

    acc.bind_provider(Provider::GitHub);
    wait(&mut acc, |a| a.open_url.is_some());
    acc.cancel();
    assert_eq!(acc.busy(), Busy::Idle);
    std::thread::sleep(POLL_EVERY * 2);
    acc.poll();
    assert!(acc.error().is_none(), "a cancelled attempt leaves nothing behind");

    // signed out there is nothing to add to
    let mut out = load(&scratch("bind-nobody"), &platform.base);
    out.bind_provider(Provider::GitHub);
    assert_eq!(out.busy(), Busy::Idle);
}

#[test]
fn a_provider_is_removed_unless_it_is_the_only_way_in() {
    let platform = Fake::start(vec![
        json_route("DELETE /api/me/identities/github", 409, json!({ "error": "last_login_method", "message": "x" })).times(1),
        json_route("DELETE /api/me/identities/github", 200, json!({ "user": { "id": 1, "display_name": "Jack", "providers": [] } })),
    ]);
    let mut acc = load(&signed_in_file("v9p_ok"), &platform.base);
    acc.remove_provider(Provider::GitHub);
    wait(&mut acc, |a| !a.is_updating_phone() && a.error().is_some());
    assert_eq!(acc.error(), Some(tr("It is the only way you can sign in, so it cannot be removed")));
    acc.remove_provider(Provider::GitHub);
    wait(&mut acc, |a| !a.is_updating_phone() && a.error().is_none() && a.user().is_some_and(|u| u.providers.is_empty()));
}

/// Against a running platform: `V9_TEST_PLATFORM=https://… cargo test -p v9-client --lib real_platform -- --ignored`.
/// Nothing is created there: the sign-in stops at the provider's page.
#[test]
#[ignore = "needs a platform: set V9_TEST_PLATFORM"]
fn real_platform_hands_out_the_provider_pages() {
    let Ok(base) = std::env::var("V9_TEST_PLATFORM") else { panic!("V9_TEST_PLATFORM is not set") };
    let mut acc = load(&scratch("real"), base.trim_end_matches('/'));
    for (provider, prefix) in [(Provider::GitHub, "https://github.com/login/oauth/authorize?client_id="), (Provider::Google, "https://accounts.google.com/o/oauth2/v2/auth?client_id=")] {
        acc.sign_in_browser(provider);
        wait(&mut acc, |a| a.open_url.is_some() || a.error().is_some());
        let url = acc.take_open_url().unwrap_or_else(|| panic!("no page for {provider:?}: {:?}", acc.error()));
        assert!(url.starts_with(prefix), "{url}");
        acc.cancel();
    }
}

/// A signed-in computer is online on a real platform. Needs a session made by hand (the platform signs in
/// with GitHub / Google only): `V9_TEST_PLATFORM`, `V9_TEST_TOKEN` (the token of a device's session) and
/// `V9_TEST_DEVICE` (that device's id).
#[test]
#[ignore = "needs a platform and a session: set V9_TEST_PLATFORM, V9_TEST_TOKEN, V9_TEST_DEVICE"]
fn real_platform_shows_this_computer_online() {
    let (Ok(base), Ok(token), Ok(device)) = (std::env::var("V9_TEST_PLATFORM"), std::env::var("V9_TEST_TOKEN"), std::env::var("V9_TEST_DEVICE")) else {
        panic!("V9_TEST_PLATFORM, V9_TEST_TOKEN and V9_TEST_DEVICE are needed")
    };
    let base = base.trim_end_matches('/').to_string();
    let path = scratch("real-online");
    let saved = Saved { client_key: "v9-real-test".into(), token: token.clone(), device_id: device.clone(), user: Some(User { id: 0, display_name: "x".into(), ..Default::default() }), avatar_cached_for: String::new(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

    let mut acc = load(&path, &base);
    wait(&mut acc, |a| a.is_online() && a.devices().iter().any(|d| d.id == device));
    println!("connected over {}; devices: {:?}", acc.platform(), acc.devices());

    // the platform agrees
    let listed = request(&base, "GET", "/api/devices", Some(&token), None).unwrap();
    let mine = listed.body["devices"].as_array().unwrap().iter().find(|d| d["id"] == device.as_str()).unwrap().clone();
    assert_eq!(mine["online"], true, "the platform lists this computer as online: {mine}");

    // signing out cuts it off
    drop(acc);
    std::thread::sleep(Duration::from_millis(1500));
    let listed = request(&base, "GET", "/api/devices", Some(&token), None).unwrap();
    let mine = listed.body["devices"].as_array().unwrap().iter().find(|d| d["id"] == device.as_str()).unwrap().clone();
    assert_eq!(mine["online"], false, "and offline once the window is gone: {mine}");
}

#[test]
fn device_icon_survives_restart_and_can_be_reset() {
    let path = scratch("device-icon");
    let reopen = || load(&path, "http://127.0.0.1:1");
    let mut account = reopen();
    assert_eq!(account.device_icon(), "");
    account.set_device_icon("panda");
    let mut restored = reopen();
    assert_eq!(restored.device_icon(), "panda");
    restored.set_device_icon("");
    assert_eq!(reopen().device_icon(), "");
}

#[test]
fn github_avatar_falls_back_and_survives_offline() {
    let url = "https://avatars.githubusercontent.com/u/123?v=4";
    let small = github_thumbnail(url).unwrap();
    assert_eq!(small, format!("{url}&s=192"));
    assert!(github_thumbnail("https://example.org/u/123").is_none());
    let path = scratch("github-avatar");
    let seen = std::cell::Cell::new(0);
    let show = |a: Avatar| {
        assert_eq!(&a.rgba[..4], &[20, 30, 40, 255]);
        seen.set(seen.get() + 1);
    };
    load_github_avatar(&path, None, &small, url, |address| {
        if address == small { Some(vec![0]) } else { Some(png(96, 96, [20, 30, 40, 255])) }
    }, show);
    assert_eq!(seen.get(), 1);
    load_github_avatar(&path, None, &small, url, |_| None, show);
    assert_eq!(seen.get(), 2);
}

#[test]
fn a_picked_picture_becomes_a_small_square_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    // noise does not compress: the picture has to be made smaller until it fits
    let mut seed = 12345u32;
    let noisy = image::RgbImage::from_fn(1200, 600, |_, _| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        image::Rgb([(seed >> 8) as u8, (seed >> 16) as u8, (seed >> 24) as u8])
    });
    let file = dir.path().join("wide.png");
    noisy.save(&file).unwrap();
    let jpeg = super::prepare_avatar(&file).unwrap();
    assert!(jpeg.len() <= 100 * 1024, "{} bytes", jpeg.len());
    assert_eq!(&jpeg[..3], &[0xff, 0xd8, 0xff]);
    let decoded = image::load_from_memory(&jpeg).unwrap();
    assert_eq!(decoded.width(), decoded.height());
    let text = dir.path().join("note.txt");
    std::fs::write(&text, "not a picture").unwrap();
    assert!(super::prepare_avatar(&text).is_err());
    assert_eq!(super::USER_NAME_MAX, 15);
}

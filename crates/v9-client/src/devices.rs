//! A browser and the iOS Simulator that the agent can drive, and the user can watch and use.
//!
//! The agent reaches them through the `browser` and `simulator` tools of the proxy's MCP server,
//! which forward here as `v9/browser` and `v9/simulator` requests. The browser uses system WebKit on macOS by default,
//! or a private Chromium session over DevTools elsewhere and for V9_BROWSER overrides;
//! the simulator is driven with `xcrun simctl` (and `idb`, when installed, for touch and
//! keyboard input). The macOS panel embeds WebKit directly. Other panels display frames from [`View`].

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use v9_core::rpc::RpcError;

/// Default viewport for standalone sessions. Embedded WebKit follows the panel size.
pub const VIEW_W: u32 = 1000;
pub const VIEW_H: u32 = 700;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Browser,
    Simulator,
}

/// What a panel draws.
#[derive(Default, Clone)]
pub struct View {
    /// Bumped with every new picture.
    pub seq: u64,
    pub image: Option<Arc<Vec<u8>>>,
    pub status: String,
    pub url: String,
}

static VIEWS: Mutex<[Option<View>; 2]> = Mutex::new([None, None]);
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();
static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static LAST_POLL: Mutex<[Option<Instant>; 2]> = Mutex::new([None, None]);

fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("devices runtime"))
}

fn slot(k: Kind) -> usize {
    k as usize
}

/// The panels give the egui context once, so a new picture can wake the window.
pub fn set_ctx(ctx: &eframe::egui::Context) {
    let _ = CTX.set(ctx.clone());
}

pub fn view(k: Kind) -> View {
    VIEWS.lock().unwrap()[slot(k)].clone().unwrap_or_default()
}

fn update(k: Kind, f: impl FnOnce(&mut View)) {
    let mut v = VIEWS.lock().unwrap();
    f(v[slot(k)].get_or_insert_with(View::default));
    drop(v);
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

fn set_image(k: Kind, bytes: Vec<u8>) {
    update(k, |v| {
        v.seq += 1;
        v.image = Some(Arc::new(bytes));
    });
}

fn set_status(k: Kind, s: impl Into<String>) {
    let s = s.into();
    update(k, |v| v.status = s);
}

/// Called every frame the panel is on screen: refreshes the picture about once a second, but only
/// when the device is already running (looking never starts a browser).
pub fn poll(k: Kind) {
    let mut last = LAST_POLL.lock().unwrap();
    let due = last[slot(k)].is_none_or(|t| t.elapsed() > Duration::from_millis(if k == Kind::Browser { 1000 } else { 1500 }));
    if due {
        last[slot(k)] = Some(Instant::now());
        drop(last);
        rt().spawn(async move {
            match k {
                Kind::Browser => {
                    if let Some(c) = BROWSER.lock().await.clone() {
                        let _ = browser_shot(&c).await;
                    }
                }
                Kind::Simulator => {
                    let _ = sim_shot("booted").await;
                }
            }
        });
    }
}

/// What the user does in the panel.
pub enum Input {
    Navigate(String),
    Click(f32, f32),
    Scroll(f32),
    Back,
    Forward,
    Reload,
    Swipe(f32, f32, f32, f32),
    Boot,
}

pub fn user(k: Kind, input: Input) {
    rt().spawn(async move {
        #[cfg(target_os = "macos")]
        if k == Kind::Browser && native::enabled() {
            let (method, params) = match input {
                Input::Navigate(url) => ("Page.navigate", json!({"url": normalize_url(&url)})),
                Input::Back => ("Page.back", json!({})),
                Input::Forward => ("Page.forward", json!({})),
                Input::Reload => ("Page.reload", json!({})),
                _ => return,
            };
            let result = async { browser_session().await?.call(method, params).await }.await;
            set_status(k, result.err().unwrap_or_default());
            return;
        }
        let r = match (k, input) {
            (Kind::Browser, Input::Navigate(u)) => browser(&json!({"action": "navigate", "url": u})).await,
            (Kind::Browser, Input::Click(x, y)) => browser(&json!({"action": "click", "x": x, "y": y})).await,
            (Kind::Browser, Input::Scroll(dy)) => browser(&json!({"action": "scroll", "dy": dy})).await,
            (Kind::Browser, Input::Back) => browser(&json!({"action": "back"})).await,
            (Kind::Browser, Input::Forward) => browser(&json!({"action": "forward"})).await,
            (Kind::Browser, Input::Reload) => browser(&json!({"action": "reload"})).await,
            (Kind::Simulator, Input::Click(x, y)) => simulator(&json!({"action": "tap", "x": x, "y": y})).await,
            (Kind::Simulator, Input::Swipe(a, b, c, d)) => simulator(&json!({"action": "swipe", "x": a, "y": b, "x2": c, "y2": d})).await,
            (Kind::Simulator, Input::Boot) => simulator(&json!({"action": "boot"})).await,
            _ => Ok(Reply::text("")),
        };
        if let Err(e) = r {
            set_status(k, e);
        }
    });
}

// ---------------------------------------------------------------- the request from the agent

pub struct Reply {
    pub text: String,
    pub image: Option<Vec<u8>>,
}

impl Reply {
    fn text(s: impl Into<String>) -> Reply {
        Reply { text: s.into(), image: None }
    }
}

/// `v9/browser` and `v9/simulator`: the answer is `{text, image?: {data, mimeType}}`.
pub async fn handle(method: &str, params: Value) -> Result<Value, RpcError> {
    let method = method.to_string();
    let r = rt()
        .spawn(async move {
            match method.as_str() {
                "v9/browser" => browser(&params).await,
                "v9/simulator" => simulator(&params).await,
                other => Err(format!("unknown method {other}")),
            }
        })
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?;
    match r {
        Ok(r) => {
            let mut v = json!({"text": r.text});
            if let Some(img) = r.image {
                v["image"] = json!({"data": STANDARD.encode(img), "mimeType": "image/jpeg"});
            }
            Ok(v)
        }
        Err(e) => Err(RpcError::internal(e)),
    }
}

// ---------------------------------------------------------------- the browser (DevTools protocol)

/// The requests sent to the browser that wait for their answer, by message id.
type CdpPending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Cdp {
    tx: mpsc::UnboundedSender<String>,
    pending: CdpPending,
    next: AtomicU64,
    session: String,
    _child: Option<tokio::process::Child>,
}

static BROWSER: tokio::sync::Mutex<Option<Arc<Cdp>>> = tokio::sync::Mutex::const_new(None);

impl Cdp {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let line = json!({"id": id, "method": method, "params": params, "sessionId": self.session}).to_string();
        if self.tx.send(line).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("the browser has closed".into());
        }
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("the browser has closed".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("{method} timed out"))
            }
        }
    }

    fn alive(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Evaluates JavaScript in the page and returns the value.
    async fn eval(&self, expression: &str) -> Result<Value, String> {
        let r = self.call("Runtime.evaluate", json!({"expression": expression, "returnByValue": true, "awaitPromise": true})).await?;
        if let Some(e) = r.get("exceptionDetails") {
            return Err(format!("script error: {}", e["exception"]["description"].as_str().or(e["text"].as_str()).unwrap_or("unknown")));
        }
        Ok(r["result"]["value"].clone())
    }
}

#[cfg(any(windows, test))]
fn bundled_browser(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let path = exe.parent()?.join("browser").join("chrome.exe");
    path.is_file().then_some(path)
}

pub(crate) fn chromium_executable() -> Result<String, String> {
    std::env::var("V9_BROWSER").ok().or_else(chrome_path)
        .ok_or_else(|| "Chromium unavailable. Restore the complete V9 bundle or set V9_BROWSER.".into())
}

fn chrome_path() -> Option<String> {
    #[cfg(windows)]
    if let Some(path) = std::env::current_exe().ok().and_then(|exe| bundled_browser(&exe)) {
        return Some(path.to_string_lossy().into_owned());
    }
    let mut found = vec![
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
        "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/microsoft-edge",
    ];
    found.retain(|p| std::path::Path::new(p).exists());
    found.first().map(|s| s.to_string())
}

#[cfg(target_os = "macos")]
async fn webkit() -> Result<Arc<Cdp>, String> {
    use tokio::io::AsyncWriteExt;
    let mut child = Command::new(crate::mac_helper().map_err(|e| e.to_string())?)
        .arg("--webkit").arg(VIEW_W.to_string()).arg(VIEW_H.to_string())
        .stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true)
        .spawn().map_err(|e| format!("Cannot start bundled WebKit helper: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let pending: CdpPending = Arc::default();
    let waiting = pending.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                line = rx.recv() => {
                    let Some(mut line) = line else { break };
                    line.push('\n');
                    if stdin.write_all(line.as_bytes()).await.is_err() { break; }
                }
                response = lines.next_line() => {
                    let Ok(Some(line)) = response else { break };
                    deliver(&waiting, &line);
                }
            }
        }
        waiting.lock().unwrap().clear();
    });
    let session = Arc::new(Cdp { tx, pending, next: AtomicU64::new(1), session: String::new(), _child: Some(child) });
    session.call("Page.navigate", json!({"url":"about:blank"})).await?;
    Ok(session)
}

fn deliver(waiting: &CdpPending, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let Some(id) = v["id"].as_u64() else { return };
    if let Some(tx) = waiting.lock().unwrap().remove(&id) {
        let _ = tx.send(match v.get("error") {
            Some(e) => Err(e["message"].as_str().unwrap_or("error").to_string()),
            None => Ok(v["result"].clone()),
        });
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod native {
    use super::*;
    use std::ffi::{c_char, CStr, CString};
    use std::sync::atomic::AtomicBool;
    static ENABLED: AtomicBool = AtomicBool::new(false);
    static PENDING: OnceLock<CdpPending> = OnceLock::new();

    #[cfg_attr(test, allow(dead_code))]
    pub fn enable() {
        ENABLED.store(std::env::var_os("V9_BROWSER").is_none(), Ordering::Release);
    }

    pub fn enabled() -> bool {
        ENABLED.load(Ordering::Acquire)
    }

    unsafe extern "C" {
        fn v9_web_request(input: *const c_char, respond: extern "C" fn(*const c_char));
    }

    extern "C" fn receive(line: *const c_char) {
        // Swift keeps the UTF-8 response alive for this callback.
        if let Some(waiting) = PENDING.get() {
            deliver(waiting, &unsafe { CStr::from_ptr(line) }.to_string_lossy());
        }
    }

    pub(super) fn session() -> Arc<Cdp> {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending = PENDING.get_or_init(Default::default).clone();
        rt().spawn(async move {
            while let Some(line) = rx.recv().await {
                // JSON escapes NUL. Swift copies the request before dispatching it.
                let input = CString::new(line).unwrap();
                unsafe { v9_web_request(input.as_ptr(), receive) };
            }
        });
        Arc::new(Cdp { tx, pending, next: AtomicU64::new(1), session: String::new(), _child: None })
    }

    pub extern "C" fn url_changed(ptr: *const c_char) {
        let url = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
        if view(Kind::Browser).url != url {
            update(Kind::Browser, |v| v.url = url.into_owned());
        }
    }
}

async fn launch() -> Result<Arc<Cdp>, String> {
    #[cfg(target_os = "macos")]
    if native::enabled() { return Ok(native::session()); }
    #[cfg(target_os = "macos")]
    if std::env::var_os("V9_BROWSER").is_none() {
        match webkit().await {
            Ok(session) => return Ok(session),
            Err(e) if chrome_path().is_none() => return Err(e),
            Err(e) => eprintln!("WebKit unavailable ({e}), using Chromium"),
        }
    }
    let path = chromium_executable()?;
    let profile = std::env::temp_dir().join(format!("v9-browser-profile-{}", std::process::id()));
    let mut cmd = Command::new(&path);
    cmd.args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--hide-scrollbars", "--mute-audio", "--disable-gpu"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--window-size={VIEW_W},{VIEW_H}"))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {path}: {e}"))?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let mut lines = BufReader::new(stderr).lines();
    let ws = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(l)) = lines.next_line().await {
            if let Some(u) = l.split("DevTools listening on ").nth(1) {
                return Some(u.trim().to_string());
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .ok_or("the browser did not start")?;
    // keep draining so the browser never blocks on a full pipe
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

    let (socket, _) = tokio_tungstenite::connect_async(ws.as_str()).await.map_err(|e| format!("cannot connect to the browser: {e}"))?;
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let pending: CdpPending = Arc::default();
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if sink.send(Message::text(line)).await.is_err() {
                break;
            }
        }
    });
    let waiting = pending.clone();
    tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            if let Message::Text(t) = msg {
                deliver(&waiting, t.as_str());
            }
        }
        // the browser is gone: wake everything still waiting
        waiting.lock().unwrap().clear();
    });
    let mut cdp = Cdp { tx, pending, next: AtomicU64::new(1), session: String::new(), _child: Some(child) };
    let target = cdp.call("Target.createTarget", json!({"url": "about:blank"})).await?;
    let attached = cdp.call("Target.attachToTarget", json!({"targetId": target["targetId"], "flatten": true})).await?;
    cdp.session = attached["sessionId"].as_str().ok_or("the browser gave no session")?.to_string();
    cdp.call("Page.enable", json!({})).await?;
    cdp.call("Emulation.setDeviceMetricsOverride", json!({"width": VIEW_W, "height": VIEW_H, "deviceScaleFactor": 1, "mobile": false})).await?;
    Ok(Arc::new(cdp))
}

async fn browser_session() -> Result<Arc<Cdp>, String> {
    let mut slot = BROWSER.lock().await;
    if let Some(c) = slot.as_ref().filter(|c| c.alive()) {
        return Ok(c.clone());
    }
    set_status(Kind::Browser, "Starting the browser…");
    let c = launch().await.inspect_err(|e| set_status(Kind::Browser, e.clone()))?;
    *slot = Some(c.clone());
    set_status(Kind::Browser, "");
    Ok(c)
}

async fn browser_shot(c: &Cdp) -> Result<Vec<u8>, String> {
    let r = c.call("Page.captureScreenshot", json!({"format": "jpeg", "quality": 75})).await?;
    let bytes = STANDARD.decode(r["data"].as_str().unwrap_or("")).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    if native::enabled() {
        if let Ok(Value::String(url)) = c.eval("location.href").await { update(Kind::Browser, |v| v.url = url); }
        return Ok(bytes);
    }
    set_image(Kind::Browser, bytes.clone());
    if let Ok(u) = c.eval("location.href").await {
        let u = u.as_str().unwrap_or("").to_string();
        update(Kind::Browser, |v| v.url = u);
    }
    Ok(bytes)
}

fn key_event(key: &str) -> Option<(&'static str, &'static str, u32, &'static str)> {
    // (key, code, windowsVirtualKeyCode, text)
    Some(match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter", 13, "\r"),
        "tab" => ("Tab", "Tab", 9, ""),
        "escape" | "esc" => ("Escape", "Escape", 27, ""),
        "backspace" => ("Backspace", "Backspace", 8, ""),
        "delete" => ("Delete", "Delete", 46, ""),
        "space" => (" ", "Space", 32, " "),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, ""),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, ""),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, ""),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, ""),
        "pagedown" => ("PageDown", "PageDown", 34, ""),
        "pageup" => ("PageUp", "PageUp", 33, ""),
        "home" => ("Home", "Home", 36, ""),
        "end" => ("End", "End", 35, ""),
        _ => return None,
    })
}

fn normalize_url(u: &str) -> String {
    let u = u.trim();
    if u.contains("://") || u.starts_with("about:") || u.starts_with("data:") {
        u.to_string()
    } else if u.starts_with("localhost") || u.starts_with("127.0.0.1") || u.starts_with("[::1]") {
        format!("http://{u}")
    } else {
        format!("https://{u}")
    }
}

const ELEMENTS_JS: &str = r#"(() => {
  const sel = 'a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=tab],[role=menuitem],[onclick],[contenteditable=true]';
  const out = [];
  for (const e of document.querySelectorAll(sel)) {
    const r = e.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) continue;
    const st = getComputedStyle(e);
    if (st.visibility === 'hidden' || st.display === 'none') continue;
    const label = (e.innerText || e.value || e.placeholder || e.getAttribute('aria-label') || e.title || e.alt || '').trim().replace(/\s+/g, ' ').slice(0, 60);
    let path = e.tagName.toLowerCase();
    if (e.id) path += '#' + CSS.escape(e.id);
    else if (e.getAttribute('name')) path += '[name="' + e.getAttribute('name') + '"]';
    out.push(`${out.length + 1}. <${e.tagName.toLowerCase()}${e.type ? ' type=' + e.type : ''}> "${label}" ${path} at (${Math.round(r.x + r.width / 2)}, ${Math.round(r.y + r.height / 2)})`);
    if (out.length >= 80) break;
  }
  return out.join('\n');
})()"#;

async fn wait_ready(c: &Cdp) {
    for _ in 0..75 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if c.eval("document.readyState").await.ok().and_then(|v| v.as_str().map(|s| s == "complete")).unwrap_or(false) {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
}

async fn center_of(c: &Cdp, a: &Value) -> Result<(f64, f64), String> {
    if let Some(sel) = a["selector"].as_str() {
        let js = format!(
            "(() => {{ const e = document.querySelector({}); if (!e) return null; e.scrollIntoView({{block: 'center', inline: 'center'}}); const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()",
            Value::String(sel.to_string())
        );
        let v = c.eval(&js).await?;
        let (x, y) = (v[0].as_f64(), v[1].as_f64());
        return x.zip(y).ok_or_else(|| format!("nothing matches {sel}"));
    }
    a["x"].as_f64().zip(a["y"].as_f64()).ok_or_else(|| "give a \"selector\", or \"x\" and \"y\"".to_string())
}

async fn browser(a: &Value) -> Result<Reply, String> {
    let action = a["action"].as_str().ok_or("\"action\" is required")?;
    let c = browser_session().await?;
    let mut text = String::new();
    match action {
        "navigate" => {
            let url = normalize_url(a["url"].as_str().ok_or("\"url\" is required")?);
            let r = c.call("Page.navigate", json!({"url": url})).await?;
            if let Some(e) = r["errorText"].as_str() {
                return Err(format!("cannot open {url}: {e}"));
            }
            wait_ready(&c).await;
            text = format!("Opened {url}");
        }
        "back" | "forward" | "reload" => {
            let js = match action {
                "back" => "history.back()",
                "forward" => "history.forward()",
                _ => "location.reload()",
            };
            let _ = c.eval(js).await;
            wait_ready(&c).await;
        }
        "click" => {
            let (x, y) = center_of(&c, a).await?;
            for (t, n) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
                c.call("Input.dispatchMouseEvent", json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": n})).await?;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            text = format!("Clicked ({}, {})", x.round(), y.round());
        }
        "type" => {
            let s = a["text"].as_str().ok_or("\"text\" is required")?;
            if a["selector"].is_string() {
                let (x, y) = center_of(&c, a).await?;
                for (t, n) in [("mousePressed", 1), ("mouseReleased", 1)] {
                    c.call("Input.dispatchMouseEvent", json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": n})).await?;
                }
            }
            c.call("Input.insertText", json!({"text": s})).await?;
            if a["submit"].as_bool().unwrap_or(false) {
                press(&c, "Enter").await?;
                wait_ready(&c).await;
            }
            text = format!("Typed {} characters", s.chars().count());
        }
        "key" => {
            let k = a["key"].as_str().ok_or("\"key\" is required")?;
            press(&c, k).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        "scroll" => {
            let dy = a["dy"].as_f64().unwrap_or(400.0);
            c.call("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": VIEW_W / 2, "y": VIEW_H / 2, "deltaX": 0, "deltaY": dy})).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        "text" => {
            let v = c.eval("document.title + '\\n\\n' + document.body.innerText").await?;
            let s = v.as_str().unwrap_or("");
            text = s.chars().take(30_000).collect();
            browser_shot(&c).await.ok();
            return Ok(Reply::text(text));
        }
        "elements" => {
            let v = c.eval(ELEMENTS_JS).await?;
            let size = c.eval("innerWidth + 'x' + innerHeight").await?;
            text = format!("Interactive elements in view ({}):\n{}", size.as_str().unwrap_or(""), v.as_str().unwrap_or(""));
        }
        "eval" => {
            let v = c.eval(a["expression"].as_str().ok_or("\"expression\" is required")?).await?;
            return Ok(Reply::text(serde_json::to_string_pretty(&v).unwrap_or_default().chars().take(30_000).collect::<String>()));
        }
        "screenshot" => {}
        other => return Err(format!("unknown browser action {other}")),
    }
    let img = browser_shot(&c).await?;
    let url = view(Kind::Browser).url;
    Ok(Reply { text: format!("{}{}Page: {url}", text, if text.is_empty() { "" } else { "\n" }), image: Some(img) })
}

async fn press(c: &Cdp, key: &str) -> Result<(), String> {
    match key_event(key) {
        Some((k, code, vk, text)) => {
            let mut down = json!({"type": if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "key": k, "code": code, "windowsVirtualKeyCode": vk});
            if !text.is_empty() {
                down["text"] = json!(text);
            }
            c.call("Input.dispatchKeyEvent", down).await?;
            c.call("Input.dispatchKeyEvent", json!({"type": "keyUp", "key": k, "code": code, "windowsVirtualKeyCode": vk})).await?;
            Ok(())
        }
        None if key.chars().count() == 1 => c.call("Input.insertText", json!({"text": key})).await.map(|_| ()),
        None => Err(format!("unknown key {key}")),
    }
}

// ---------------------------------------------------------------- the iOS Simulator

async fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| format!("{program} timed out"))?
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("{program} is not installed") } else { e.to_string() })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{program} {}: {}", args.first().unwrap_or(&""), err.trim()))
    }
}

async fn simctl(args: &[&str]) -> Result<String, String> {
    if !cfg!(target_os = "macos") {
        return Err("The iOS Simulator requires macOS and Xcode".into());
    }
    // Avoid triggering the developer tools installation dialog on panel refresh.
    static SIMCTL: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    let tool = SIMCTL.get_or_try_init(|| async {
        let hint = "Install Xcode and select it in Xcode Settings → Locations → Command Line Tools. Install an iOS runtime in Components.";
        let developer = match std::env::var("DEVELOPER_DIR") {
            Ok(dir) => dir,
            Err(_) => run("/usr/bin/xcode-select", &["-p"]).await.map_err(|_| hint.to_string())?,
        };
        let dir = std::path::Path::new(developer.trim());
        let bin = if dir.extension().is_some_and(|e| e == "app") {
            dir.join("Contents/Developer/usr/bin/simctl")
        } else {
            dir.join("usr/bin/simctl")
        };
        if !bin.is_file() { return Err(hint.to_string()); }
        Ok::<_, String>(bin.to_string_lossy().into_owned())
    }).await?;
    run(tool, args).await.map_err(|e| {
        if e.contains("unable to find utility") || e.contains("not installed") || e.contains("developer path") || e.contains("developer tools") {
            format!("Install Xcode, select it in Xcode Settings → Locations → Command Line Tools, then install an iOS runtime in Components. {e}")
        } else { e }
    })
}

/// Screen size in points per device, when `idb` can tell it (touch input uses points).
static POINTS: Mutex<Option<HashMap<String, (u32, u32)>>> = Mutex::new(None);

async fn points(udid: &str) -> Option<(u32, u32)> {
    if let Some(p) = POINTS.lock().unwrap().as_ref().and_then(|m| m.get(udid)) {
        return Some(*p);
    }
    let out = run(&idb_program(), &["describe", "--udid", udid, "--json"]).await.ok()?;
    let v: Value = serde_json::from_str(&out).ok()?;
    let d = &v["screen_dimensions"];
    let p = (d["width_points"].as_u64()? as u32, d["height_points"].as_u64()? as u32);
    POINTS.lock().unwrap().get_or_insert_with(HashMap::new).insert(udid.to_string(), p);
    Some(p)
}

async fn sim_shot(udid: &str) -> Result<(Vec<u8>, Option<(u32, u32)>), String> {
    let path = std::env::temp_dir().join(format!("v9-sim-{}.png", std::process::id()));
    let p = path.to_string_lossy().to_string();
    if let Err(e) = simctl(&["io", udid, "screenshot", "--type=png", &p]).await {
        set_status(Kind::Simulator, if e.contains("Xcode") || e.contains("not installed") { e.clone() } else { "No simulator is running. Boot one to start.".to_string() });
        return Err(e);
    }
    let raw = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
    let _ = tokio::fs::remove_file(&path).await;
    let pts = points(udid).await;
    let jpeg = tokio::task::spawn_blocking(move || {
        let img = image::load_from_memory(&raw).map_err(|e| e.to_string())?;
        // one picture pixel per point when the size is known, so coordinates carry over to taps
        let img = match pts {
            Some((w, h)) => img.resize_exact(w, h, image::imageops::FilterType::Triangle),
            None if img.width() > 600 => img.resize(600, 2000, image::imageops::FilterType::Triangle),
            None => img,
        };
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&img.to_rgb8()).map_err(|e| e.to_string())?;
        Ok::<_, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    set_image(Kind::Simulator, jpeg.clone());
    set_status(Kind::Simulator, "");
    Ok((jpeg, pts))
}

async fn first_iphone() -> Result<(String, String), String> {
    let out = simctl(&["list", "devices", "available", "-j"]).await?;
    let v: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    let mut best: Option<(String, String, String)> = None;
    for (runtime, list) in v["devices"].as_object().into_iter().flatten() {
        if !runtime.contains("iOS") {
            continue;
        }
        for d in list.as_array().into_iter().flatten() {
            let name = d["name"].as_str().unwrap_or("");
            if name.starts_with("iPhone") {
                let cand = (runtime.clone(), name.to_string(), d["udid"].as_str().unwrap_or("").to_string());
                // the newest runtime, then the last name (the newest model sorts last)
                if best.as_ref().is_none_or(|b| (&cand.0, &cand.1) > (&b.0, &b.1)) {
                    best = Some(cand);
                }
            }
        }
    }
    best.map(|(_, n, u)| (n, u)).ok_or_else(|| "No iPhone simulator is available. Install an iOS runtime in Xcode Settings → Components and create an iPhone in Devices and Simulators.".to_string())
}

async fn simulator(a: &Value) -> Result<Reply, String> {
    if !cfg!(target_os = "macos") {
        return Err("the iOS Simulator needs a Mac".into());
    }
    let action = a["action"].as_str().ok_or("\"action\" is required")?;
    let udid = a["device"].as_str().unwrap_or("booted").to_string();
    let need = |k: &str| a[k].as_str().ok_or(format!("\"{k}\" is required"));
    let num = |k: &str| a[k].as_f64().ok_or(format!("\"{k}\" is required"));
    let mut text = String::new();
    match action {
        "list" => {
            let out = simctl(&["list", "devices", "available", "-j"]).await?;
            let v: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
            let mut lines = Vec::new();
            for (runtime, list) in v["devices"].as_object().into_iter().flatten() {
                for d in list.as_array().into_iter().flatten() {
                    lines.push(format!("{} | {} | {} | {}", d["name"].as_str().unwrap_or(""), runtime.rsplit('.').next().unwrap_or(runtime), d["state"].as_str().unwrap_or(""), d["udid"].as_str().unwrap_or("")));
                }
            }
            return Ok(Reply::text(format!("name | runtime | state | udid\n{}", lines.join("\n"))));
        }
        "boot" => {
            let target = match a["device"].as_str() {
                Some(d) => d.to_string(),
                None => {
                    let (name, id) = first_iphone().await?;
                    text = format!("Booting {name}\n");
                    id
                }
            };
            set_status(Kind::Simulator, "Booting…");
            if let Err(e) = simctl(&["boot", &target]).await {
                if !e.contains("current state: Booted") {
                    return Err(e);
                }
            }
            let _ = run("open", &["-a", "Simulator"]).await;
            simctl(&["bootstatus", &target, "-b"]).await.ok();
        }
        "shutdown" => {
            simctl(&["shutdown", &udid]).await?;
            set_status(Kind::Simulator, "No simulator is running. Boot one to start.");
            return Ok(Reply::text("Shut down"));
        }
        "install" => {
            simctl(&["install", &udid, need("app_path")?]).await?;
            text = "Installed".into();
        }
        "launch" => {
            let out = simctl(&["launch", &udid, need("bundle_id")?]).await?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            text = format!("Launched {}", out.trim());
        }
        "terminate" => {
            simctl(&["terminate", &udid, need("bundle_id")?]).await?;
            text = "Terminated".into();
        }
        "open_url" => {
            simctl(&["openurl", &udid, need("url")?]).await?;
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        "appearance" => {
            simctl(&["ui", &udid, "appearance", need("mode")?]).await?;
        }
        "tap" => {
            let (x, y) = (num("x")?, num("y")?);
            idb(&["ui", "tap", &x.round().to_string(), &y.round().to_string(), "--udid", &udid]).await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        "swipe" => {
            let (x, y, x2, y2) = (num("x")?, num("y")?, num("x2")?, num("y2")?);
            let s = [x, y, x2, y2].map(|n| n.round().to_string());
            idb(&["ui", "swipe", &s[0], &s[1], &s[2], &s[3], "--udid", &udid]).await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        "type" => {
            idb(&["ui", "text", need("text")?, "--udid", &udid]).await?;
        }
        "button" => {
            idb(&["ui", "button", &need("name")?.to_ascii_uppercase(), "--udid", &udid]).await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        "screenshot" => {}
        other => return Err(format!("unknown simulator action {other}")),
    }
    let (img, pts) = sim_shot(&udid).await?;
    let size = pts.map(|(w, h)| format!("Screen: {w}x{h} points; tap coordinates are pixels of this picture."));
    Ok(Reply { text: format!("{text}{}", size.unwrap_or_else(|| "Touch input needs idb (brew install idb-companion, pip install fb-idb); screenshots work without it.".into())), image: Some(img) })
}

fn idb_program() -> String {
    ["/opt/homebrew/bin/idb", "/usr/local/bin/idb"]
        .into_iter().find(|p| std::path::Path::new(p).is_file()).unwrap_or("idb").into()
}

async fn idb(args: &[&str]) -> Result<String, String> {
    run(&idb_program(), args).await.map_err(|e| if e.contains("not installed") { "touch and keyboard input need idb: brew install idb-companion && pip3 install fb-idb".to_string() } else { e })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_browser_is_relative_to_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("V9 便携版");
        let exe = app.join("v9-client.exe");
        let browser = app.join("browser/chrome.exe");
        assert!(bundled_browser(&exe).is_none());
        std::fs::create_dir_all(browser.parent().unwrap()).unwrap();
        std::fs::write(&browser, []).unwrap();
        assert_eq!(bundled_browser(&exe), Some(browser));
    }

    #[test]
    fn urls_get_a_scheme() {
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(normalize_url("localhost:3000"), "http://localhost:3000");
        assert_eq!(normalize_url("http://a.b"), "http://a.b");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn webkit_without_chromium() {
        let session = webkit().await.unwrap();
        session.call("Page.navigate", json!({"url":"data:text/html,<body style='background:red'>V9</body>"})).await.unwrap();
        let bytes = browser_shot(&session).await.unwrap();
        let shot = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(shot.dimensions(), (VIEW_W, VIEW_H));
        let pixel = shot.get_pixel(500, 350);
        assert!(pixel[0] > 230 && pixel[1] < 20, "{pixel:?}");
        assert_eq!(session.eval("document.body.innerText").await.unwrap(), "V9");
    }

    /// Uses system WebKit on macOS or Chromium elsewhere: `cargo test -p v9-client browser_roundtrip -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn browser_roundtrip() {
        #[cfg(windows)]
        if std::env::var_os("V9_TEST_BUNDLE").is_some() {
            let expected = bundled_browser(&std::env::current_exe().unwrap()).unwrap();
            assert_eq!(chrome_path().as_deref(), expected.to_str());
            assert!(std::env::var_os("V9_BROWSER").is_none());
        }
        let r = handle("v9/browser", json!({"action": "navigate", "url": "data:text/html,<title>hi</title><button id=b onclick=\"document.title='clicked'\">Go</button>"})).await.unwrap();
        assert!(r["image"]["data"].as_str().is_some_and(|d| d.len() > 100));
        let e = handle("v9/browser", json!({"action": "elements"})).await.unwrap();
        assert!(e["text"].as_str().unwrap().contains("button#b"), "{e}");
        handle("v9/browser", json!({"action": "click", "selector": "#b"})).await.unwrap();
        let t = handle("v9/browser", json!({"action": "text"})).await.unwrap();
        assert!(t["text"].as_str().unwrap().starts_with("clicked"), "{t}");
        handle("v9/browser", json!({"action":"eval","expression":"document.body.innerHTML='<input id=q>'"})).await.unwrap();
        handle("v9/browser", json!({"action":"type","selector":"#q","text":"你好 V9"})).await.unwrap();
        let result = handle("v9/browser", json!({"action":"eval","expression":"Promise.resolve(document.querySelector('#q').value)"})).await.unwrap();
        assert_eq!(result["text"], "\"你好 V9\"");
    }
}

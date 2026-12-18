//! Network requests as a tool of the agent (`v9/http`, reached through the proxy's `http` tool).
//! The request is made from this computer, so the agent reaches what the user's network reaches (a
//! staging server, an intranet page, the user's own public IP) and the proxy machine is not involved.
//! Off unless the user turns it on in Settings. The first request to a host asks; a request that
//! changes something (anything but GET and HEAD) always asks.

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use v9_core::rpc::RpcError;

use crate::local;
use crate::model::{Event, OptionRow};
use crate::runtime::Emit;

const ALLOW: &str = "allow_once";
const ALLOW_HOST: &str = "allow_always";
const DENY: &str = "reject_once";
const DEFAULT_BYTES: usize = 100_000;
const MAX_BYTES: usize = 1_000_000;
const MAX_REQUEST_BODY: usize = 1_000_000;
const MAX_REDIRECTS: usize = 5;

pub(crate) struct AgentHttp {
    thread: String,
    emit: Emit,
    asks: Mutex<std::collections::HashMap<String, oneshot::Sender<Option<String>>>>,
    /// Hosts the user allowed for this thread (reads only).
    hosts: Mutex<HashSet<String>>,
    next: AtomicU64,
    /// Tests: overrides the Settings switch.
    forced: Option<bool>,
}

/// `(scheme, host, port)` of an http(s) URL.
fn parts(url: &str) -> Option<(String, String)> {
    let uri: ureq::http::Uri = url.parse().ok()?;
    let scheme = uri.scheme_str()?.to_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = uri.host()?.trim_matches(|c| c == '[' || c == ']').to_lowercase();
    let port = uri.port_u16().map(|p| format!(":{p}")).unwrap_or_default();
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    Some((scheme, format!("{host}{port}")))
}

/// Loopback, link-local and private addresses: the user's own machine and network.
fn is_private(host: &str) -> bool {
    // "host", "host:port", "::1", "[::1]:port"
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None if host.matches(':').count() == 1 => host.split(':').next().unwrap_or(host),
        None => host,
    };
    if name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") || name.ends_with(".internal") || !name.contains('.') && !name.contains(':') {
        return true;
    }
    match name.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified(),
        Ok(std::net::IpAddr::V6(a)) => a.is_loopback() || a.is_unspecified() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80,
        Err(_) => false,
    }
}

impl AgentHttp {
    pub(crate) fn new(thread: String, emit: Emit) -> Self {
        AgentHttp { thread, emit, asks: Mutex::default(), hosts: Mutex::default(), next: AtomicU64::new(1), forced: None }
    }

    #[cfg(test)]
    pub fn forced(mut self, on: bool) -> Self {
        self.forced = Some(on);
        self
    }

    /// The user's answer to a question this tool asked. False when the question is not ours.
    pub fn answer(&self, req: &str, option: Option<String>) -> bool {
        match self.asks.lock().unwrap().remove(req) {
            Some(tx) => {
                let _ = tx.send(option);
                true
            }
            None => false,
        }
    }

    async fn confirm(&self, title: String, host: &str, may_trust: bool) -> bool {
        let req = format!("v9http-{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.asks.lock().unwrap().insert(req.clone(), tx);
        let mut options = vec![OptionRow { id: ALLOW.into(), name: "Allow".into(), kind: ALLOW.into() }];
        if may_trust {
            options.push(OptionRow { id: ALLOW_HOST.into(), name: "Allow this host for this thread".into(), kind: ALLOW_HOST.into() });
        }
        options.push(OptionRow { id: DENY.into(), name: "Deny".into(), kind: DENY.into() });
        self.emit.event(Event::Permission { thread: self.thread.clone(), req, title, options });
        match rx.await.ok().flatten().as_deref() {
            Some(ALLOW) => true,
            Some(ALLOW_HOST) => {
                self.hosts.lock().unwrap().insert(host.to_string());
                true
            }
            _ => false,
        }
    }

    pub async fn handle(&self, params: &Value) -> Result<Value, RpcError> {
        if !self.forced.unwrap_or_else(local::agent_http) {
            return Err(RpcError::internal("the user has not allowed agents to make network requests (Settings > Agents)"));
        }
        let err = |m: String| RpcError::internal(m);
        let url = params["url"].as_str().map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| err("\"url\" is required".into()))?.to_string();
        let (_, host) = parts(&url).ok_or_else(|| err("\"url\" must be an http or https address".into()))?;
        let method = params["method"].as_str().unwrap_or("GET").to_uppercase();
        if !["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"].contains(&method.as_str()) {
            return Err(err(format!("method {method} is not supported (GET, HEAD, POST, PUT, PATCH, DELETE)")));
        }
        let body = match &params["body"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        };
        if body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BODY) {
            return Err(err("\"body\" is too large".into()));
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        for (k, v) in params["headers"].as_object().into_iter().flatten() {
            let v = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
            if k.eq_ignore_ascii_case("host") || k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
                continue;
            }
            headers.push((k.clone(), v));
        }
        let timeout = Duration::from_secs(params["timeout_secs"].as_u64().unwrap_or(30).clamp(1, 120));
        let max_bytes = (params["max_bytes"].as_u64().unwrap_or(DEFAULT_BYTES as u64) as usize).clamp(1000, MAX_BYTES);

        let reads = method == "GET" || method == "HEAD";
        let known = reads && self.hosts.lock().unwrap().contains(&host);
        if !known {
            let private = if is_private(&host) { " (an address on your own machine or network)" } else { "" };
            let shown_body = body.as_ref().map(|b| format!("\n{}", b.chars().take(300).collect::<String>())).unwrap_or_default();
            if !self.confirm(format!("{method} {url}{private}{shown_body}"), &host, reads).await {
                return Err(err("the user denied the network request".into()));
            }
        }

        let allowed = self.hosts.lock().unwrap().clone();
        let own_host = host.clone();
        let text = tokio::task::spawn_blocking(move || fetch(&url, &method, &headers, body, timeout, max_bytes, &own_host, &allowed))
            .await
            .map_err(|e| err(e.to_string()))?
            .map_err(err)?;
        Ok(json!({"text": text}))
    }
}

/// Makes the request and describes the answer. A redirect to the same host is followed (up to
/// five times); one to another host is reported, not followed, since the user allowed one host.
#[allow(clippy::too_many_arguments)]
fn fetch(url: &str, method: &str, headers: &[(String, String)], body: Option<String>, timeout: Duration, max_bytes: usize, own_host: &str, _allowed: &HashSet<String>) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).max_redirects(0).http_status_as_error(false).build().into();
    let (mut url, mut method, mut body) = (url.to_string(), method.to_string(), body);
    let mut hops: Vec<String> = Vec::new();
    for _ in 0..=MAX_REDIRECTS {
        let mut req = ureq::http::Request::builder().method(method.as_str()).uri(url.as_str());
        let mut has_agent = false;
        for (k, v) in headers {
            has_agent |= k.eq_ignore_ascii_case("user-agent");
            req = req.header(k.as_str(), v.as_str());
        }
        if !has_agent {
            req = req.header("User-Agent", concat!("v9-client/", env!("CARGO_PKG_VERSION")));
        }
        let req = req.body(body.clone().unwrap_or_default()).map_err(|e| e.to_string())?;
        let mut resp = agent.run(req).map_err(|e| format!("request failed: {e}"))?;
        let status = resp.status();
        if status.is_redirection() {
            if let Some(loc) = resp.headers().get("location").and_then(|l| l.to_str().ok()) {
                let next = resolve(&url, loc);
                let same = next.as_deref().and_then(parts).is_some_and(|(_, h)| h == own_host);
                if let (Some(next), true) = (next.as_ref(), same) {
                    hops.push(format!("{} {}", status.as_u16(), url));
                    if status.as_u16() == 303 || ((status.as_u16() == 301 || status.as_u16() == 302) && method == "POST") {
                        method = "GET".into();
                        body = None;
                    }
                    url = next.clone();
                    continue;
                }
            }
        }
        let mut out = format!("HTTP {} {}\n", status.as_u16(), status.canonical_reason().unwrap_or(""));
        if !hops.is_empty() {
            out.push_str(&format!("[followed redirects: {}]\n", hops.join(" -> ")));
        }
        out.push_str(&format!("[url: {url}]\n"));
        for (k, v) in resp.headers().iter().take(40) {
            out.push_str(&format!("{}: {}\n", k, v.to_str().unwrap_or("(binary)")));
        }
        if status.is_redirection() {
            out.push_str("[redirected to another host: not followed, make a new request if you mean to]\n");
        }
        if method == "HEAD" {
            return Ok(out);
        }
        let kind = resp.headers().get("content-type").and_then(|c| c.to_str().ok()).unwrap_or("").to_lowercase();
        let mut data = Vec::new();
        resp.body_mut().as_reader().take(max_bytes as u64 + 1).read_to_end(&mut data).map_err(|e| format!("reading the answer failed: {e}"))?;
        let cut = data.len() > max_bytes;
        data.truncate(max_bytes);
        out.push('\n');
        let texty = kind.is_empty() || ["text/", "json", "xml", "javascript", "html", "yaml", "x-www-form"].iter().any(|k| kind.contains(k));
        if !texty && std::str::from_utf8(&data).is_err() {
            out.push_str(&format!("[binary answer ({kind}), {} bytes read: not shown]", data.len()));
        } else {
            out.push_str(&String::from_utf8_lossy(&data));
            if cut {
                out.push_str(&format!("\n[cut at {max_bytes} bytes: ask for a smaller part, or raise max_bytes]"));
            }
        }
        return Ok(out);
    }
    Err("too many redirects".into())
}

/// A redirect target against the address it came from.
fn resolve(base: &str, loc: &str) -> Option<String> {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    let (scheme, host) = parts(base)?;
    if let Some(rest) = loc.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    if loc.starts_with('/') {
        return Some(format!("{scheme}://{host}{loc}"));
    }
    let dir = base.split(['?', '#']).next()?.rsplit_once('/')?.0;
    Some(format!("{dir}/{loc}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Out;
    use std::io::Write;
    use std::sync::{mpsc, Arc};

    /// A one-answer web server on this machine: returns its address.
    fn serve(answer: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn an_agent_asks_before_a_request_and_reads_the_answer() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (tx, rx) = mpsc::channel();
        let emit = Emit::for_test(tx, rt.handle().clone());
        let url = serve("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ip\":\"1\"}\n");
        let off = AgentHttp::new("t".into(), emit.clone()).forced(false);
        assert!(rt.block_on(off.handle(&json!({"url": url}))).is_err(), "off by default");
        let http = Arc::new(AgentHttp::new("t".into(), emit).forced(true));
        assert!(rt.block_on(http.handle(&json!({"url": "file:///etc/passwd"}))).is_err());
        let job = { let h = http.clone(); let u = url.clone(); rt.spawn(async move { h.handle(&json!({"url": u})).await }) };
        let asked = loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("the user is asked first") {
                Out::Event(Event::Permission { req, title, options, .. }) => break (req, title, options),
                _ => {}
            }
        };
        assert!(asked.1.starts_with("GET http://127.0.0.1") && asked.1.contains("your own machine"), "{}", asked.1);
        assert!(asked.2.iter().any(|o| o.id == "allow_always"), "a read may trust the host");
        assert!(http.answer(&asked.0, Some("allow_always".into())));
        let out = rt.block_on(job).unwrap().unwrap();
        let text = out["text"].as_str().unwrap();
        assert!(text.starts_with("HTTP 200 OK") && text.contains("{\"ip\":\"1\"}"), "{text}");
        // the host is trusted for reads now: no second question, but a write always asks
        let again = rt.block_on(http.handle(&json!({"url": url, "method": "HEAD"}))).unwrap();
        assert!(again["text"].as_str().unwrap().starts_with("HTTP 200"));
        let post = { let h = http.clone(); let u = url.clone(); rt.spawn(async move { h.handle(&json!({"url": u, "method": "POST", "body": "x"})).await }) };
        let asked = loop {
            if let Out::Event(Event::Permission { req, title, options, .. }) = rx.recv_timeout(Duration::from_secs(10)).expect("a write asks") {
                break (req, title, options);
            }
        };
        assert!(asked.1.starts_with("POST ") && !asked.2.iter().any(|o| o.id == "allow_always"));
        assert!(http.answer(&asked.0, Some("reject_once".into())));
        assert!(rt.block_on(post).unwrap().is_err(), "a denied request is an error the agent sees");
    }

    #[test]
    fn hosts_and_private_addresses() {
        assert_eq!(parts("https://Example.com/a?b=1").unwrap().1, "example.com");
        assert_eq!(parts("http://127.0.0.1:8080/x").unwrap().1, "127.0.0.1:8080");
        assert!(parts("file:///etc/passwd").is_none() && parts("ftp://x/").is_none() && parts("nonsense").is_none());
        for h in ["localhost:3000", "127.0.0.1", "192.168.1.5", "10.0.0.2:80", "169.254.169.254", "printer", "nas.local", "[::1]", "[::1]:3000", "::1", "[fe80::1]", "[fd00::2]"] {
            assert!(is_private(h), "{h}");
        }
        for h in ["example.com", "8.8.8.8", "ifconfig.me"] {
            assert!(!is_private(h), "{h}");
        }
    }

    #[test]
    fn redirect_targets_resolve_against_where_they_came_from() {
        assert_eq!(resolve("https://a.com/x/y?q=1", "/z").unwrap(), "https://a.com/z");
        assert_eq!(resolve("https://a.com/x/y", "w").unwrap(), "https://a.com/x/w");
        assert_eq!(resolve("https://a.com/x", "//b.com/p").unwrap(), "https://b.com/p");
        assert_eq!(resolve("https://a.com/x", "http://c.com/").unwrap(), "http://c.com/");
    }
}

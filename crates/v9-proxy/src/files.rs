//! Files the agent made, for a client on another computer. The agent works on this machine, so
//! the picture or report it names in its reply is here and not on the client. The client asks for
//! it with `v9/fetch_file`; the proxy only hands out a file whose path the agent itself wrote in
//! this connection, of a kind that is a document or a picture, up to `MAX_FILE` bytes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

pub const METHOD: &str = "v9/fetch_file";
/// Base64 grows it by a third, and a WebSocket frame holds 16 MiB.
pub const MAX_FILE: u64 = 10 << 20;
const MAX_SEEN: usize = 2000;

const KINDS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "tsv", "txt", "md", "json", "html", "zip", "mp3", "wav", "mp4", "mov",
];

pub fn allowed_kind(path: &Path) -> bool {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).is_some_and(|e| KINDS.contains(&e.as_str()))
}

/// Files handed to a client and when: the sweeper deletes them once they are old enough.
static SERVED: Mutex<Option<HashMap<String, SystemTime>>> = Mutex::new(None);
static SWEEPER: OnceLock<()> = OnceLock::new();

/// Starts the cleanup that deletes served files `ttl_hours` after they were served (0: never).
pub fn start_cleanup(ttl_hours: u64) {
    if ttl_hours == 0 {
        return;
    }
    SWEEPER.get_or_init(|| {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(600));
            loop {
                tick.tick().await;
                sweep(Duration::from_secs(ttl_hours * 3600), SystemTime::now());
            }
        });
    });
}

/// Deletes the served files older than `ttl` at `now`; returns how many went.
fn sweep(ttl: Duration, now: SystemTime) -> usize {
    let mut guard = SERVED.lock().unwrap();
    let Some(map) = guard.as_mut() else { return 0 };
    let old: Vec<String> = map.iter().filter(|(_, at)| now.duration_since(**at).is_ok_and(|age| age >= ttl)).map(|(p, _)| p.clone()).collect();
    for p in &old {
        map.remove(p);
        let _ = std::fs::remove_file(p);
    }
    old.len()
}

fn served(path: &str) {
    SERVED.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_string(), SystemTime::now());
}

#[derive(Default)]
pub struct Seen(Mutex<HashSet<String>>);

fn words(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.extend(
            s.split(|c: char| c.is_whitespace() || "()（）[]，。：；、,;:\"'“”‘’<>`*".contains(c)).filter(|w| w.starts_with('/') && w.len() > 2).map(str::to_string),
        ),
        Value::Array(a) => a.iter().for_each(|x| words(x, out)),
        Value::Object(o) => o.values().for_each(|x| words(x, out)),
        _ => {}
    }
}

impl Seen {
    /// Remembers the file paths in a line the agent sent.
    pub fn note(&self, line: &str) {
        if !line.contains('/') {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        let mut found = Vec::new();
        words(&v, &mut found);
        found.retain(|p| allowed_kind(Path::new(p)));
        if found.is_empty() {
            return;
        }
        let mut seen = self.0.lock().unwrap();
        if seen.len() + found.len() > MAX_SEEN {
            seen.clear();
        }
        seen.extend(found);
    }

    /// For a `v9/fetch_file` request: the path asked for, when it may be handed out.
    pub fn wanted(&self, line: &str) -> Option<(Value, String)> {
        if !line.contains(METHOD) {
            return None;
        }
        let v: Value = serde_json::from_str(line).ok()?;
        if v["method"] != json!(METHOD) {
            return None;
        }
        let path = v["params"]["path"].as_str()?.to_string();
        self.0.lock().unwrap().contains(&path).then(|| (v["id"].clone(), path))
    }
}

/// The answer to a fetch: the file's name, size and bytes (base64), or an error.
pub async fn read(id: Value, path: String) -> String {
    let result = async {
        let meta = tokio::fs::metadata(&path).await.map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a file".to_string());
        }
        if meta.len() > MAX_FILE {
            return Err(format!("the file is larger than {} MB", MAX_FILE >> 20));
        }
        let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        served(&path);
        Ok(json!({"name": name, "size": bytes.len(), "data": b64(&bytes)}))
    }
    .await;
    match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e}}),
    }
    .to_string()
}

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_the_agent_wrote_are_handed_out() {
        let seen = Seen::default();
        let ask = |p: &str| json!({"jsonrpc": "2.0", "id": 7, "method": METHOD, "params": {"path": p}}).to_string();
        assert!(seen.wanted(&ask("/home/v9/a.png")).is_none());
        seen.note(&json!({"method": "session/update", "params": {"update": {"title": "View Image /home/v9/a.png", "text": "see `/home/v9/b b.pdf` and /etc/passwd"}}}).to_string());
        assert_eq!(seen.wanted(&ask("/home/v9/a.png")), Some((json!(7), "/home/v9/a.png".to_string())));
        assert!(seen.wanted(&ask("/etc/passwd")).is_none());
    }

    #[test]
    fn served_files_are_deleted_after_their_time() {
        let file = std::env::temp_dir().join(format!("v9-served-{}.png", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        served(file.to_str().unwrap());
        let now = SystemTime::now();
        assert_eq!(sweep(Duration::from_secs(3600), now), 0);
        assert!(file.exists());
        assert_eq!(sweep(Duration::from_secs(3600), now + Duration::from_secs(7200)), 1);
        assert!(!file.exists());
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(b64(b"hello"), "aGVsbG8=");
        assert_eq!(b64(b"ab"), "YWI=");
        assert_eq!(b64(b""), "");
    }
}

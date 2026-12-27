//! Files the agent made, for a client on another computer. The agent works on this machine, so
//! the picture or report it names in its reply is here and not on the client. The client asks for
//! it with `v9/fetch_file`; the proxy only hands out a file whose path the agent itself wrote in
//! this connection, of a kind that is a document or a picture, up to `MAX_FILE` bytes.

pub(crate) mod blocks;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

pub const METHOD: &str = "v9/fetch_file";
/// The client sends a file to this computer: `{name, data}` (base64), answered with where it is.
pub const UPLOAD: &str = "v9/upload_file";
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
    // Share the encoding budget across sessions. Waiting futures hold only the request.
    static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = READS.acquire().await.unwrap();
    let result = async {
        use tokio::io::AsyncReadExt;
        let meta = tokio::fs::metadata(&path).await.map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a file".to_string());
        }
        if meta.len() > MAX_FILE {
            return Err(format!("the file is larger than {} MB", MAX_FILE >> 20));
        }
        let mut file = tokio::fs::File::open(&path).await.map_err(|e| e.to_string())?;
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let size = meta.len() as usize;
        // Base64 contains no JSON escapes. Encode directly into the final response.
        let mut out = format!(r#"{{"jsonrpc":"2.0","id":{},"result":{{"name":{},"size":{},"data":""#, id, json!(name), size);
        out.reserve_exact(size.div_ceil(3) * 4 + 3);
        let mut buf = vec![0; size.clamp(1, 48 * 1024)];
        let mut left = size;
        while left > 0 {
            let n = left.min(buf.len());
            file.read_exact(&mut buf[..n]).await.map_err(|e| e.to_string())?;
            append_b64(&mut out, &buf[..n]);
            left -= n;
        }
        if file.read(&mut buf[..1]).await.map_err(|e| e.to_string())? != 0 {
            return Err("file changed during download".to_string());
        }
        out.push_str(r#""}}"#);
        served(&path);
        Ok(out)
    }
    .await;
    result.unwrap_or_else(|e| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e}}).to_string())
}

/// Saves a file the client sent (`v9/upload_file`) and, for Word and Excel, a plain-text copy beside it,
/// made by the same reader the client uses (`v9_doc`). The answer names both paths.
pub async fn upload(line: &str) -> Option<String> {
    if !line.contains(UPLOAD) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["method"] != json!(UPLOAD) {
        return None;
    }
    let id = v["id"].clone();
    let result = save_upload(&v["params"]).await;
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e}}),
    }
    .to_string())
}

async fn save_upload(params: &Value) -> Result<Value, String> {
    let name: String = Path::new(params["name"].as_str().unwrap_or(""))
        .file_name()
        .map(|n| n.to_string_lossy().chars().filter(|c| !c.is_control()).take(120).collect())
        .unwrap_or_default();
    if name.is_empty() || name.starts_with('.') {
        return Err("bad file name".into());
    }
    let data = params["data"].as_str().ok_or("no data")?;
    if data.len() as u64 > MAX_FILE / 3 * 4 + 8 {
        return Err(format!("the file is larger than {} MB", MAX_FILE >> 20));
    }
    let bytes = decode_b64(data).ok_or("bad base64")?;
    let mut tag = [0u8; 6];
    getrandom::fill(&mut tag).map_err(|e| e.to_string())?;
    let base = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join(".v9").join("uploads");
    let dir = base.join(tag.iter().map(|b| format!("{b:02x}")).collect::<String>());
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let file = dir.join(&name);
    tokio::fs::write(&file, &bytes).await.map_err(|e| e.to_string())?;
    served(&file.to_string_lossy());
    let mut out = json!({"path": file.to_string_lossy()});
    if matches!(v9_doc::kind(&file), Some(v9_doc::Kind::Word | v9_doc::Kind::Excel)) {
        let copy = dir.join(format!("{name}.txt"));
        let source = file.clone();
        let text = tokio::task::spawn_blocking(move || v9_doc::extract(&source)).await.map_err(|e| e.to_string())?;
        if let Ok(text) = text {
            if tokio::fs::write(&copy, text).await.is_ok() {
                served(&copy.to_string_lossy());
                out["text_path"] = json!(copy.to_string_lossy());
            }
        }
    }
    Ok(out)
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// Every non-final chunk must contain a multiple of three bytes.
fn append_b64(out: &mut String, bytes: &[u8]) {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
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
    fn base64_round_trips() {
        for n in 0..9usize {
            let bytes: Vec<u8> = (0..n as u8).map(|b| b.wrapping_mul(37)).collect();
            let mut enc = String::new();
            append_b64(&mut enc, &bytes);
            assert_eq!(decode_b64(&enc).unwrap(), bytes);
        }
        assert!(decode_b64("a$b").is_none());
    }

    #[test]
    fn base64_matches_the_standard() {
        let b64 = |bytes: &[u8]| {
            let mut out = String::new();
            append_b64(&mut out, bytes);
            out
        };
        assert_eq!(b64(b"hello"), "aGVsbG8=");
        assert_eq!(b64(b"ab"), "YWI=");
        assert_eq!(b64(b""), "");
    }
}

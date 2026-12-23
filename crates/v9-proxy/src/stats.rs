//! A history of the proxy's own memory, so a client can draw the trend per server.
//!
//! A sample every `INTERVAL` seconds (Linux: from `/proc`), kept in memory and appended to
//! `$HOME/.v9/stats.log`, so a restart keeps the curve. A client asks for it on a connection opened with
//! `?stats=1`: the proxy answers one text message and closes, and starts no agent for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub const INTERVAL: u64 = 300;
/// A week of samples.
const KEEP: usize = 2016;

/// Unix seconds, the main process's resident KiB, the whole service's MiB, open client connections, agent processes.
pub type Sample = [u64; 5];

static HISTORY: Mutex<VecDeque<Sample>> = Mutex::new(VecDeque::new());
static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

/// Counts one open client connection until dropped.
pub struct Connected;

impl Connected {
    pub fn new() -> Self {
        CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        Connected
    }
}

impl Default for Connected {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn file() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".v9/stats.log"))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn push(s: Sample) {
    let mut h = HISTORY.lock().unwrap();
    if h.len() >= KEEP {
        h.pop_front();
    }
    h.push_back(s);
}

fn parse(line: &str) -> Option<Sample> {
    let mut it = line.split_whitespace().map(|n| n.parse::<u64>());
    let s = [it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?];
    it.next().is_none().then_some(s)
}

/// The reading now, or `None` where there is no `/proc`.
fn read() -> Option<Sample> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let rss = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?.split_whitespace().next()?.parse().ok()?;
    let pid = std::process::id();
    let kids = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| {
            std::fs::read_to_string(e.path().join("stat"))
                .ok()
                // "pid (name) state ppid ...": the name may hold spaces, so count from its closing bracket
                .and_then(|s| s.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1).map(str::to_string)))
                .is_some_and(|ppid| ppid == pid.to_string())
        })
        .count() as u64;
    // the service's cgroup counts the agents and what they start; without one, only this process is known
    let service = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|c| c.lines().find_map(|l| l.strip_prefix("0::").map(str::to_string)))
        .and_then(|p| std::fs::read_to_string(format!("/sys/fs/cgroup{}/memory.current", p.trim())).ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(rss / 1024, |b| b >> 20);
    Some([now(), rss, service, CONNECTIONS.load(Ordering::Relaxed) as u64, kids])
}

/// Loads the saved history and starts sampling. Does nothing where there is no `/proc`.
pub fn start() {
    if read().is_none() {
        return;
    }
    let path = file();
    if let Some(text) = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
        let lines: Vec<&str> = text.lines().collect();
        for l in lines.iter().skip(lines.len().saturating_sub(KEEP)) {
            if let Some(s) = parse(l) {
                push(s);
            }
        }
        // drop what is older than the history kept
        let kept: String = HISTORY.lock().unwrap().iter().map(|s| format!("{} {} {} {} {}\n", s[0], s[1], s[2], s[3], s[4])).collect();
        if let Some(p) = &path {
            let _ = std::fs::write(p, kept);
        }
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(INTERVAL));
        loop {
            tick.tick().await;
            let Some(s) = read() else { continue };
            push(s);
            if let Some(p) = &path {
                use std::io::Write;
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                    let _ = writeln!(f, "{} {} {} {} {}", s[0], s[1], s[2], s[3], s[4]);
                }
            }
        }
    });
}

/// The answer to a stats connection: the history, with a reading from this moment at its end.
pub fn report() -> String {
    let mut samples: Vec<Sample> = HISTORY.lock().unwrap().iter().copied().collect();
    if let Some(now) = read() {
        samples.push(now);
    }
    serde_json::json!({"intervalSecs": INTERVAL, "samples": samples}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip_and_bad_ones_are_dropped() {
        assert_eq!(parse("1 2 3 4 5"), Some([1, 2, 3, 4, 5]));
        assert_eq!(parse("1 2 3 4"), None);
        assert_eq!(parse("1 2 3 4 5 6"), None);
        assert_eq!(parse("a 2 3 4 5"), None);
    }

    #[test]
    fn the_history_is_bounded() {
        for i in 0..(KEEP as u64 + 10) {
            push([i, 0, 0, 0, 0]);
        }
        let h = HISTORY.lock().unwrap();
        assert!(h.len() <= KEEP);
        assert_eq!(h.back().unwrap()[0], KEEP as u64 + 9);
    }

    #[test]
    fn connections_are_counted_while_held() {
        let before = CONNECTIONS.load(Ordering::Relaxed);
        let c = Connected::new();
        assert!(CONNECTIONS.load(Ordering::Relaxed) > before);
        drop(c);
    }
}

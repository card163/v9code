//! Source control for an agent: the same `git` the Source Control panel runs, on a project's folder.
//! Each call is a short git command and is answered at once; fetching and pushing can take long, so
//! those run on a thread of their own and their outcome is read from `status`.

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};

use super::cmd::git;
use super::*;

/// The outcome of the last pull/push per folder: `None` while it runs.
type SyncResults = HashMap<PathBuf, Option<Result<String, String>>>;
static SYNCS: Mutex<Option<SyncResults>> = Mutex::new(None);

const MAX_DIFF: usize = 60_000;

fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut at = max;
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        s.truncate(at);
        s.push_str("\n… (cut)");
    }
    s
}

fn paths_of(args: &Value) -> Vec<String> {
    args["paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str()).map(str::to_string).collect()).unwrap_or_default()
}

/// A path must stay inside the repository.
fn checked(paths: &[String]) -> Result<(), String> {
    match paths.iter().find(|p| p.starts_with('-') || p.split('/').any(|s| s == "..") || Path::new(p).is_absolute()) {
        Some(bad) => Err(format!("{bad:?}: give paths relative to the project folder, inside it")),
        None => Ok(()),
    }
}

fn with_paths(head: &[&str], paths: &[String]) -> Vec<String> {
    head.iter().map(|s| s.to_string()).chain(["--".to_string()]).chain(paths.iter().cloned()).collect()
}

fn run(dir: &Path, args: &[String]) -> Result<String, String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    git(dir, &refs)
}

fn status(dir: &Path) -> Result<Value, String> {
    let out = git(dir, &["status", "--porcelain=v1", "-b", "-uall"])?;
    let mut lines = out.lines();
    let branch = lines.next().unwrap_or("").trim_start_matches("## ").to_string();
    let files: Vec<Value> = lines
        .filter(|l| l.len() > 3)
        .take(300)
        .map(|l| {
            let (x, y) = (l.as_bytes()[0] as char, l.as_bytes()[1] as char);
            json!({"path": &l[3..], "staged": if x == ' ' || x == '?' { Value::Null } else { json!(x.to_string()) }, "unstaged": if y == ' ' { Value::Null } else { json!(if x == '?' { "untracked".to_string() } else { y.to_string() }) }})
        })
        .collect();
    let sync = SYNCS.lock().unwrap().as_ref().and_then(|m| m.get(dir).cloned()).map(|r| match r {
        None => json!("running"),
        Some(Ok(s)) => json!({"ok": s}),
        Some(Err(e)) => json!({"failed": e}),
    });
    Ok(json!({"folder": dir.to_string_lossy(), "branch": branch, "files": files, "last_sync": sync}))
}

/// Carries out one source control operation on the repository of `dir`.
pub fn op(dir: &Path, op: &str, args: &Value) -> Result<Value, String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder on this computer", dir.display()));
    }
    let message = || args["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).map(str::to_string);
    match op {
        "git_status" => status(dir),
        "git_diff" => {
            let paths = paths_of(args);
            checked(&paths)?;
            let mut head = vec!["diff", "--no-color"];
            if args["staged"].as_bool() == Some(true) {
                head.push("--cached");
            }
            let out = run(dir, &with_paths(&head, &paths))?;
            Ok(json!({"diff": cut(out, MAX_DIFF)}))
        }
        "git_log" => {
            let n = args["limit"].as_u64().unwrap_or(20).clamp(1, 100).to_string();
            let out = git(dir, &["log", &format!("-{n}"), "--date=short", "--pretty=format:%h\t%ad\t%an\t%s"])?;
            let commits: Vec<Value> = out.lines().filter_map(|l| {
                let mut f = l.splitn(4, '\t');
                Some(json!({"hash": f.next()?, "date": f.next()?, "author": f.next()?, "subject": f.next()?}))
            }).collect();
            Ok(json!({"commits": commits}))
        }
        "git_stage" | "git_unstage" => {
            let paths = paths_of(args);
            checked(&paths)?;
            let all = args["all"].as_bool() == Some(true);
            if paths.is_empty() && !all {
                return Err("give \"paths\" (relative to the project folder) or \"all\": true".into());
            }
            let stage = op == "git_stage";
            let a: Vec<String> = match (stage, all) {
                (true, true) => vec!["add".into(), "-A".into()],
                (true, false) => with_paths(&["add"], &paths),
                (false, true) => vec!["reset".into(), "-q".into()],
                (false, false) => with_paths(&["reset", "-q"], &paths),
            };
            run(dir, &a)?;
            status(dir)
        }
        "git_commit" => {
            let msg = message().ok_or("\"message\" is required")?;
            let staged = git(dir, &["diff", "--cached", "--name-only"])?;
            if staged.trim().is_empty() {
                if args["all"].as_bool() == Some(true) {
                    git(dir, &["add", "-A"])?;
                } else {
                    return Err("nothing is staged: stage files first, or pass \"all\": true to commit every change".into());
                }
            }
            if git(dir, &["diff", "--cached", "--name-only"])?.trim().is_empty() {
                return Err("there is nothing to commit".into());
            }
            git(dir, &["commit", "-m", &msg])?;
            let head = git(dir, &["log", "-1", "--pretty=format:%h %s"])?;
            Ok(json!({"committed": head}))
        }
        "git_checkout" => {
            let branch = args["branch"].as_str().map(str::trim).filter(|b| !b.is_empty() && !b.starts_with('-')).ok_or("\"branch\" is required")?;
            if args["create"].as_bool() == Some(true) {
                git(dir, &["checkout", "-b", branch])?;
            } else {
                git(dir, &["checkout", branch])?;
            }
            status(dir)
        }
        "git_discard" => {
            let paths = paths_of(args);
            checked(&paths)?;
            if paths.is_empty() {
                return Err("give the \"paths\" to discard; everything at once is not offered".into());
            }
            if args["confirm"].as_bool() != Some(true) {
                return Err("discarding changes cannot be undone: ask the user, then call again with \"confirm\": true".into());
            }
            run(dir, &with_paths(&["restore", "--staged", "--worktree", "--source=HEAD"], &paths))?;
            status(dir)
        }
        "git_sync" => {
            let pull = args["pull"].as_bool() == Some(true);
            let push = args["push"].as_bool().unwrap_or(!pull);
            if !pull && !push {
                return Err("nothing to do: pass \"pull\" and/or \"push\"".into());
            }
            let key = dir.to_path_buf();
            {
                let mut m = SYNCS.lock().unwrap();
                let m = m.get_or_insert_with(HashMap::new);
                if matches!(m.get(&key), Some(None)) {
                    return Err("a pull or push of this folder is still running: read git_status".into());
                }
                m.insert(key.clone(), None);
            }
            std::thread::spawn(move || {
                let done = (|| {
                    let mut said = String::new();
                    if pull {
                        said += git(&key, &["pull", "--ff-only"])?.trim();
                    }
                    if push {
                        // no upstream yet: publish the branch under its own name
                        let out = git(&key, &["push"]).or_else(|_| git(&key, &["push", "-u", "origin", "HEAD"]))?;
                        said += out.trim();
                    }
                    Ok::<String, String>(if said.is_empty() { "done".into() } else { said })
                })();
                SYNCS.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, Some(done));
            });
            Ok(json!({"started": true, "note": "running; read the outcome as last_sync in git_status"}))
        }
        _ => Err(format!("unknown operation {op:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> PathBuf {
        let d = std::env::temp_dir().join(format!("v9-agent-git-{}-{}", std::process::id(), crate::model::new_id()));
        std::fs::create_dir_all(&d).unwrap();
        for a in [&["init", "-q"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"]] {
            git(&d, a).unwrap();
        }
        d
    }

    #[test]
    fn an_agent_stages_commits_and_reads_back_what_it_did() {
        let d = repo();
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        std::fs::write(d.join("b.txt"), "two\n").unwrap();
        let s = op(&d, "git_status", &json!({})).unwrap();
        assert_eq!(s["files"].as_array().unwrap().len(), 2);
        assert!(op(&d, "git_commit", &json!({"message": "x"})).unwrap_err().contains("nothing is staged"));
        op(&d, "git_stage", &json!({"paths": ["a.txt"]})).unwrap();
        let diff = op(&d, "git_diff", &json!({"staged": true})).unwrap();
        assert!(diff["diff"].as_str().unwrap().contains("+one"));
        let done = op(&d, "git_commit", &json!({"message": "first"})).unwrap();
        assert!(done["committed"].as_str().unwrap().ends_with("first"));
        let log = op(&d, "git_log", &json!({})).unwrap();
        assert_eq!(log["commits"][0]["subject"], "first");
        // b.txt was left out; "all" takes it
        op(&d, "git_commit", &json!({"message": "second", "all": true})).unwrap();
        assert!(op(&d, "git_status", &json!({})).unwrap()["files"].as_array().unwrap().is_empty());
        // discarding needs the confirmation, and a path inside the folder
        std::fs::write(d.join("a.txt"), "changed\n").unwrap();
        assert!(op(&d, "git_discard", &json!({"paths": ["a.txt"]})).unwrap_err().contains("confirm"));
        assert!(op(&d, "git_discard", &json!({"paths": ["../x"], "confirm": true})).is_err());
        op(&d, "git_discard", &json!({"paths": ["a.txt"], "confirm": true})).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one\n");
        let _ = std::fs::remove_dir_all(&d);
    }
}

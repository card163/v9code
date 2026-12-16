//! Checkpoints and diffs for a session's working directory, built on plain git objects.
//!
//! A checkpoint is a commit of the whole working tree (tracked and untracked, not ignored),
//! made through a private index so the user's index, branch and stash are never touched, and
//! kept alive by a ref under `refs/v9/`. Restoring writes a checkpoint's files back and
//! removes files created since; it never moves HEAD.

use std::path::Path;

use serde::Serialize;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Checkpoint {
    pub id: String,
    pub label: String,
    pub time: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileChange {
    pub path: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiffResult {
    pub files: Vec<FileChange>,
    pub patch: String,
}

async fn git(cwd: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "V9 Code")
        .env("GIT_AUTHOR_EMAIL", "v9@localhost")
        .env("GIT_COMMITTER_NAME", "V9 Code")
        .env("GIT_COMMITTER_EMAIL", "v9@localhost")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    match index {
        Some(i) => cmd.env("GIT_INDEX_FILE", i),
        None => cmd.env_remove("GIT_INDEX_FILE"),
    };
    // no console window flashing up for a child of a GUI app
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output().await.map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), err.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn repo_root(cwd: &Path) -> Result<String, String> {
    git(cwd, None, &["rev-parse", "--show-toplevel"]).await.map(|s| s.trim().to_string()).map_err(|_| "this directory is not a git repository".to_string())
}

/// A tree object holding the working tree as it is now.
async fn worktree_tree(root: &Path) -> Result<String, String> {
    let gitdir = git(root, None, &["rev-parse", "--absolute-git-dir"]).await?;
    // one index file per call: checkpoints and diffs run at the same time in one process
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let index = Path::new(gitdir.trim()).join(format!("v9-index-{}-{n}", std::process::id()));
    let _ = std::fs::remove_file(&index);
    // Seed the private index with a copy of the real one: it carries the stat cache, so `add -A`
    // hashes only the files that changed. (An index built by `read-tree` has no stat data and
    // makes git read every file.) Without a usable index, fall back to HEAD's tree.
    let mut result = Err(String::new());
    if copy_index(&Path::new(gitdir.trim()).join("index"), &index) {
        result = stage_and_write(root, &index).await;
    }
    if result.is_err() {
        let _ = std::fs::remove_file(&index);
        let _ = git(root, Some(&index), &["read-tree", "HEAD"]).await;
        result = stage_and_write(root, &index).await;
    }
    let _ = std::fs::remove_file(&index);
    result
}

/// How many working-tree scans (`add -A`) run at once. Many agents starting together would
/// otherwise all walk the same tree at the same moment and slow each other down.
static SCANS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

async fn stage_and_write(root: &Path, index: &Path) -> Result<String, String> {
    {
        let _slot = SCANS.acquire().await.map_err(|e| e.to_string())?;
        git(root, Some(index), &["add", "-A", "--", "."]).await?;
    }
    git(root, Some(index), &["write-tree"]).await.map(|s| s.trim().to_string())
}

/// Copies `from` to `to`, keeping the modification time: git treats entries newer than the
/// index file as "racy" and re-checks them, so the copy must not look newer than the original.
fn copy_index(from: &Path, to: &Path) -> bool {
    let copy = || -> std::io::Result<()> {
        let modified = std::fs::metadata(from)?.modified()?;
        std::fs::copy(from, to)?;
        std::fs::OpenOptions::new().write(true).open(to)?.set_modified(modified)
    };
    if copy().is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(to);
    false
}

fn ref_prefix(session: &str) -> String {
    let safe: String = session.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("refs/v9/{safe}")
}

pub async fn create(cwd: &Path, session: &str, label: &str) -> Result<Checkpoint, String> {
    let root = repo_root(cwd).await?;
    let root = Path::new(&root);
    let prefix = ref_prefix(session);
    // the three lookups do not depend on each other
    let (tree, head, refs) = tokio::join!(
        worktree_tree(root),
        git(root, None, &["rev-parse", "-q", "--verify", "HEAD"]),
        list_refs(root, &prefix),
    );
    let (tree, head, n) = (tree?, head.ok().map(|s| s.trim().to_string()), refs?.len() + 1);
    let label: String = label.lines().next().unwrap_or("").chars().take(120).collect();
    let mut args = vec!["commit-tree", tree.as_str(), "-m", label.as_str()];
    if let Some(h) = &head {
        args.extend(["-p", h.as_str()]);
    }
    let sha = git(root, None, &args).await?.trim().to_string();
    git(root, None, &["update-ref", &format!("{prefix}/{n:05}"), &sha]).await?;
    Ok(Checkpoint { id: sha, label, time: now() })
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

async fn list_refs(root: &Path, prefix: &str) -> Result<Vec<String>, String> {
    let out = git(root, None, &["for-each-ref", "--sort=refname", "--format=%(refname)", prefix]).await?;
    Ok(out.lines().map(String::from).collect())
}

/// Oldest first.
pub async fn list(cwd: &Path, session: &str) -> Result<Vec<Checkpoint>, String> {
    let root = repo_root(cwd).await?;
    let root = Path::new(&root);
    let out = git(root, None, &["for-each-ref", "--sort=refname", "--format=%(objectname) %(committerdate:unix) %(contents:subject)", &ref_prefix(session)]).await?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, ' ');
            Some(Checkpoint { id: p.next()?.to_string(), time: p.next()?.parse().ok()?, label: p.next().unwrap_or("").to_string() })
        })
        .collect())
}

async fn tree_of(root: &Path, spec: Option<&str>) -> Result<String, String> {
    match spec {
        None | Some("worktree") => worktree_tree(root).await,
        Some("head") => git(root, None, &["rev-parse", "HEAD^{tree}"]).await.map(|s| s.trim().to_string()),
        Some(id) => {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("bad checkpoint id {id:?}"));
            }
            git(root, None, &["rev-parse", "--verify", "-q", &format!("{id}^{{tree}}")]).await.map(|s| s.trim().to_string()).map_err(|_| format!("unknown checkpoint {id}"))
        }
    }
}

/// Changes from `from` (checkpoint id or `head`) to `to` (checkpoint id, or `worktree`/None).
pub async fn diff(cwd: &Path, from: &str, to: Option<&str>) -> Result<DiffResult, String> {
    let root = repo_root(cwd).await?;
    let root = Path::new(&root);
    let (a, b) = (tree_of(root, Some(from)).await?, tree_of(root, to).await?);
    let names = git(root, None, &["diff", "--no-color", "--find-renames", "--name-status", "-z", &a, &b]).await?;
    let stats = git(root, None, &["diff", "--no-color", "--find-renames", "--numstat", "-z", &a, &b]).await?;
    let patch = git(root, None, &["diff", "--no-color", "--find-renames", "--no-ext-diff", &a, &b]).await?;
    Ok(DiffResult { files: parse_changes(&names, &stats), patch })
}

/// `--name-status -z` and `--numstat -z` listings joined by path.
fn parse_changes(names: &str, stats: &str) -> Vec<FileChange> {
    let mut counts = std::collections::HashMap::new();
    let mut it = stats.split('\0');
    while let Some(head) = it.next() {
        let mut p = head.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (p.next(), p.next(), p.next()) else { continue };
        // a rename lists an empty path here, then the old and new path as separate fields
        let path = if path.is_empty() {
            let _old = it.next();
            it.next().unwrap_or("").to_string()
        } else {
            path.to_string()
        };
        counts.insert(path, (add.parse().unwrap_or(0u64), del.parse().unwrap_or(0u64)));
    }
    let mut out = Vec::new();
    let mut it = names.split('\0').filter(|s| !s.is_empty());
    while let Some(status) = it.next() {
        let renamed = status.starts_with('R') || status.starts_with('C');
        let path = if renamed {
            let _old = it.next();
            it.next()
        } else {
            it.next()
        };
        let Some(path) = path else { break };
        let (additions, deletions) = counts.get(path).copied().unwrap_or((0, 0));
        out.push(FileChange { path: path.to_string(), status: status[..1].to_string(), additions, deletions });
    }
    out
}

pub struct Restored {
    pub restored: usize,
    pub removed: usize,
    /// The safety checkpoint taken first, so a restore can itself be undone.
    pub safety: Checkpoint,
}

/// Puts the working tree back to a checkpoint: its files are written, files that did not
/// exist then are removed. Takes a safety checkpoint first.
pub async fn restore(cwd: &Path, session: &str, id: &str) -> Result<Restored, String> {
    let root = repo_root(cwd).await?;
    let root_path = Path::new(&root);
    let target = tree_of(root_path, Some(id)).await?;
    let safety = create(cwd, session, "Before restore").await?;
    let now_tree = tree_of(root_path, None).await?;
    let changes = git(root_path, None, &["diff", "--no-color", "--no-renames", "--name-status", "-z", &target, &now_tree]).await?;
    let mut added = Vec::new();
    let mut it = changes.split('\0').filter(|s| !s.is_empty());
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        if status == "A" {
            added.push(path.to_string());
        }
    }
    for path in &added {
        let full = root_path.join(path);
        let _ = std::fs::remove_file(&full);
        // drop directories the removal emptied
        let mut dir = full.parent();
        while let Some(d) = dir.filter(|d| d.starts_with(root_path) && *d != root_path) {
            if std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
    let changed = git(root_path, None, &["diff", "--no-color", "--no-renames", "--name-only", "-z", "--diff-filter=MD", &target, &now_tree]).await?;
    let to_write: Vec<&str> = changed.split('\0').filter(|s| !s.is_empty()).collect();
    if !to_write.is_empty() {
        let gitdir = git(root_path, None, &["rev-parse", "--absolute-git-dir"]).await?;
        let index = Path::new(gitdir.trim()).join(format!("v9-restore-{}", std::process::id()));
        let _ = std::fs::remove_file(&index);
        let result = async {
            git(root_path, Some(&index), &["read-tree", &target]).await?;
            let mut args = vec!["checkout-index", "-f", "-q", "--"];
            args.extend(to_write.iter().copied());
            git(root_path, Some(&index), &args).await
        }
        .await;
        let _ = std::fs::remove_file(&index);
        result?;
    }
    Ok(Restored { restored: to_write.len(), removed: added.len(), safety })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    async fn repo() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("v9-git-{}-{}", std::process::id(), now_nanos()));
        fs::create_dir_all(&dir).unwrap();
        git(&dir, None, &["init", "-q", "-b", "main"]).await.unwrap();
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        fs::write(dir.join(".gitignore"), "ignored.log\n").unwrap();
        git(&dir, None, &["add", "-A"]).await.unwrap();
        git(&dir, None, &["commit", "-q", "-m", "init"]).await.unwrap();
        dir
    }

    /// Unique per call: parallel tests must never share a directory.
    fn now_nanos() -> u64 {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    #[tokio::test]
    async fn a_same_size_edit_right_after_a_commit_is_still_captured() {
        // the case git's stat cache can get wrong: same size, same second as the index
        let d = repo().await;
        for round in 0..5 {
            let text = format!("{}\n", ["two", "six", "ten", "far", "tee"][round]);
            fs::write(d.join("a.txt"), &text).unwrap();
            let cp = create(&d, "s:1", "x").await.unwrap();
            let shown = git(&d, None, &["show", &format!("{}:a.txt", cp.id)]).await.unwrap();
            assert_eq!(shown, text, "round {round}");
        }
    }

    #[tokio::test]
    async fn checkpoints_work_without_a_usable_index() {
        let d = repo().await;
        fs::remove_file(d.join(".git/index")).unwrap();
        fs::write(d.join("a.txt"), "changed\n").unwrap();
        let cp = create(&d, "s:1", "x").await.unwrap();
        assert_eq!(git(&d, None, &["show", &format!("{}:a.txt", cp.id)]).await.unwrap(), "changed\n");
    }

    #[tokio::test]
    async fn checkpoints_taken_at_the_same_time_do_not_collide() {
        let d = repo().await;
        let (a, b, c) = tokio::join!(create(&d, "s:1", "a"), create(&d, "s:1", "b"), diff(&d, "head", None));
        a.unwrap();
        b.unwrap();
        c.unwrap();
    }

    #[tokio::test]
    async fn checkpoints_capture_edits_and_untracked_files_without_touching_git_state() {
        let d = repo().await;
        let head_before = git(&d, None, &["rev-parse", "HEAD"]).await.unwrap();
        fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(d.join("new.txt"), "fresh\n").unwrap();
        fs::write(d.join("ignored.log"), "noise\n").unwrap();
        let cp = create(&d, "s:1", "first").await.unwrap();

        assert_eq!(git(&d, None, &["rev-parse", "HEAD"]).await.unwrap(), head_before, "HEAD is untouched");
        assert_eq!(git(&d, None, &["diff", "--cached", "--name-only"]).await.unwrap(), "", "the index is untouched");
        let listed = list(&d, "s:1").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id.as_str(), listed[0].label.as_str()), (cp.id.as_str(), "first"));
        assert!(list(&d, "other").await.unwrap().is_empty());

        let r = diff(&d, "head", Some(&cp.id)).await.unwrap();
        let mut files: Vec<_> = r.files.iter().map(|f| (f.path.as_str(), f.status.as_str(), f.additions)).collect();
        files.sort();
        assert_eq!(files, vec![("a.txt", "M", 1), ("new.txt", "A", 1)], "ignored files stay out");
        assert!(r.patch.contains("+two") && r.patch.contains("+fresh"));
        let _ = fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn restore_rewrites_files_and_removes_what_was_added() {
        let d = repo().await;
        fs::write(d.join("a.txt"), "v1\n").unwrap();
        let cp = create(&d, "s", "v1").await.unwrap();
        fs::write(d.join("a.txt"), "v2\n").unwrap();
        fs::create_dir_all(d.join("sub/deep")).unwrap();
        fs::write(d.join("sub/deep/x.txt"), "x\n").unwrap();
        fs::write(d.join("b.txt"), "b\n").unwrap();

        let live = diff(&d, &cp.id, None).await.unwrap();
        assert_eq!(live.files.len(), 3);

        let r = restore(&d, "s", &cp.id).await.unwrap();
        assert_eq!((r.restored, r.removed), (1, 2));
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "v1\n");
        assert!(!d.join("b.txt").exists() && !d.join("sub").exists(), "added files and emptied directories go");
        assert!(diff(&d, &cp.id, None).await.unwrap().files.is_empty());

        // the safety checkpoint holds what was undone, so the restore can be undone too
        let back = restore(&d, "s", &r.safety.id).await.unwrap();
        assert_eq!(back.removed, 0);
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "v2\n");
        assert_eq!(fs::read_to_string(d.join("sub/deep/x.txt")).unwrap(), "x\n");
        let _ = fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn restore_brings_back_deleted_files() {
        let d = repo().await;
        let cp = create(&d, "s", "with a").await.unwrap();
        fs::remove_file(d.join("a.txt")).unwrap();
        let r = restore(&d, "s", &cp.id).await.unwrap();
        assert_eq!((r.restored, r.removed), (1, 0));
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "one\n");
        let _ = fs::remove_dir_all(d);
    }

    #[tokio::test]
    async fn errors_are_plain() {
        let d = std::env::temp_dir().join(format!("v9-nogit-{}", now_nanos()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(create(&d, "s", "x").await.unwrap_err(), "this directory is not a git repository");
        let r = repo().await;
        assert!(diff(&r, "nothex!", None).await.unwrap_err().contains("bad checkpoint id"));
        assert!(diff(&r, &"0".repeat(40), None).await.unwrap_err().contains("unknown checkpoint"));
        let _ = fs::remove_dir_all(d);
        let _ = fs::remove_dir_all(r);
    }

    #[tokio::test]
    async fn renames_and_a_repo_without_commits() {
        let d = repo().await;
        let base = create(&d, "s", "base").await.unwrap();
        fs::rename(d.join("a.txt"), d.join("renamed.txt")).unwrap();
        let r = diff(&d, &base.id, None).await.unwrap();
        assert_eq!(r.files.len(), 1);
        assert_eq!((r.files[0].path.as_str(), r.files[0].status.as_str()), ("renamed.txt", "R"));

        let empty = std::env::temp_dir().join(format!("v9-empty-{}", now_nanos()));
        fs::create_dir_all(&empty).unwrap();
        git(&empty, None, &["init", "-q"]).await.unwrap();
        fs::write(empty.join("f"), "x").unwrap();
        let cp = create(&empty, "s", "no HEAD yet").await.unwrap();
        assert_eq!(list(&empty, "s").await.unwrap()[0].id, cp.id);
        let _ = fs::remove_dir_all(d);
        let _ = fs::remove_dir_all(empty);
    }
}

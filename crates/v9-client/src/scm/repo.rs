//! The git side of one folder: loading its state and the operations on it (stage, commit, stash, sync, publish).

use super::*;

const STATUS_ARGS: &[&str] = &["status", "--porcelain=v1", "-b", "-z", "--untracked-files=all"];

impl CommitMode {
    pub(super) fn available(self, info: &Info, has_message: bool) -> bool {
        let has_changes = !info.changes.is_empty();
        match self {
            Self::Commit => has_message && has_changes,
            Self::Amend => info.has_commits && !info.merging && !info.rebasing && (has_message || has_changes),
            Self::Push | Self::Sync => info.has_remote && has_message && has_changes,
        }
    }
}

impl RepoView {
    pub(super) fn new(idx: usize, dir: PathBuf) -> RepoView {
        RepoView { idx, dir, repo: Repo::Unknown, message: String::new(), notice: None, selected: None, diff: None, picked_change: false, log: Vec::new(), last: None, force: true, job: None, publish: None, confirm: None, new_branch: None, open: true, conflicts_open: true, staged_open: true, changes_open: true, stash_open: true, history_open: true, open_request: None, decos: Decos::default() }
    }

    pub(super) fn name(&self) -> String {
        self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.dir.display().to_string())
    }

    pub(super) fn info(&self) -> Option<&Info> {
        match &self.repo {
            Repo::Found(i) => Some(i),
            _ => None,
        }
    }

    pub(super) fn load(&mut self) {
        self.force = false;
        self.last = Some(Instant::now());
        if !self.dir.is_dir() {
            self.repo = Repo::Missing;
            self.clear_selection();
            return;
        }
        let root = match git(&self.dir, &["rev-parse", "--show-toplevel"]) {
            Ok(r) => PathBuf::from(r.trim()),
            Err(e) => {
                self.repo = if e.contains("git not found") { Repo::NoGit } else { Repo::NoRepo };
                self.log.clear();
                self.clear_selection();
                return;
            }
        };
        let status = git(&root, STATUS_ARGS).unwrap_or_default();
        let (branch, upstream, ahead, behind, mut changes) = parse_status(&status);
        changes.sort_by_cached_key(|c| c.path.to_lowercase());
        let has_commits = git(&root, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok();
        let has_remote = git(&root, &["remote"]).map(|r| !r.trim().is_empty()).unwrap_or(false);
        let in_git = |name: &str| git(&root, &["rev-parse", "--git-path", name]).map(|p| {
            let p = PathBuf::from(p.trim());
            if p.is_absolute() { p.exists() } else { root.join(p).exists() }
        }).unwrap_or(false);
        let merging = in_git("MERGE_HEAD");
        let rebasing = in_git("rebase-merge") || in_git("rebase-apply");
        let branches: Vec<String> = git(&root, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).unwrap_or_default().lines().map(str::to_string).collect();
        let remote_branches: Vec<String> = git(&root, &["for-each-ref", "--format=%(refname:short)", "refs/remotes"]).unwrap_or_default().lines().filter_map(|r| r.split_once('/').map(|(_, b)| b.to_string())).filter(|b| b != "HEAD" && !b.is_empty() && !branches.contains(b)).collect();
        let stashes = git(&root, &["stash", "list", "--format=%gd%x1f%gs"]).unwrap_or_default().lines().filter_map(|l| {
            let (n, t) = l.split_once('\u{1f}')?;
            Some(Stash { name: n.to_string(), text: t.to_string() })
        }).collect();
        self.log = if has_commits {
            git(&root, &["log", "-n", "40", "--pretty=format:%h%x1f%s%x1f%an%x1f%ar"]).unwrap_or_default().lines().filter_map(|l| {
                let mut f = l.split('\u{1f}');
                Some(Commit { hash: f.next()?.into(), subject: f.next()?.into(), author: f.next()?.into(), when: f.next()?.into() })
            }).collect()
        } else {
            Vec::new()
        };
        // the open diff follows its file
        if let Some((path, staged)) = self.selected.clone() {
            match changes.iter().find(|c| c.path == path && (c.conflicted() || if staged { c.staged() } else { c.unstaged() })) {
                Some(c) => self.diff = Some(diff_of(&root, c, staged)),
                None => self.clear_selection(),
            }
        }
        let ignored: Vec<String> = git(&root, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]).unwrap_or_default().split('\0').filter(|r| !r.is_empty()).map(str::to_string).collect();
        self.decos = Decos::build(&root, &changes, &ignored);
        self.repo = Repo::Found(Box::new(Info { ignored, root, branch, upstream, ahead, behind, has_commits, has_remote, merging, rebasing, changes, branches, remote_branches, stashes }));
    }

    pub(super) fn root(&self) -> Option<PathBuf> {
        self.info().map(|i| i.root.clone())
    }

    /// Runs a git command now; a failure becomes the notice.
    pub(super) fn act(&mut self, args: &[&str]) {
        let Some(root) = self.root() else { return };
        self.notice = git(&root, args).err();
        self.force = true;
    }

    fn spawn(&mut self, label: &'static str, f: impl FnOnce() -> Result<String, String> + Send + 'static) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        self.notice = None;
        self.job = Some(Job { rx, label });
    }

    pub(super) fn select(&mut self, c: &Change, staged: bool) {
        if let Some(root) = self.root() {
            self.diff = Some(diff_of(&root, c, staged));
            self.selected = Some((c.path.clone(), staged));
            self.picked_change = true;
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.diff = None;
        self.picked_change = false;
    }

    pub(super) fn init(&mut self) {
        self.notice = git(&self.dir, &["init", "-b", "main"]).or_else(|_| git(&self.dir, &["init"])).err();
        self.force = true;
    }

    pub(super) fn commit(&mut self, mode: CommitMode) {
        if self.job.is_some() {
            return;
        }
        let Some(mut info) = self.info().cloned() else { return };
        let status = match git(&info.root, STATUS_ARGS) {
            Ok(status) => status,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };
        // Recheck the index before deciding which changes to stage.
        info.changes = parse_status(&status).4;
        let msg = self.message.trim().to_string();
        if !mode.available(&info, !msg.is_empty()) {
            return;
        }
        if info.changes.iter().any(|c| c.conflicted()) {
            self.notice = Some(tr("Resolve the merge conflicts first.").to_string());
            return;
        }
        if !info.changes.is_empty() && !info.changes.iter().any(|c| c.staged()) {
            self.act(&["add", "-A"]);
            if self.notice.is_some() {
                return;
            }
        }
        let mut args = vec!["commit"];
        if mode == CommitMode::Amend {
            args.push("--amend");
        }
        if msg.is_empty() {
            args.push("--no-edit");
        } else {
            args.extend(["-m", msg.as_str()]);
        }
        self.act(&args);
        if self.notice.is_some() {
            return;
        }
        self.message.clear();
        match mode {
            CommitMode::Push => self.push(false),
            CommitMode::Sync => self.push(true),
            CommitMode::Commit | CommitMode::Amend => {}
        }
    }

    pub(super) fn stash(&mut self) {
        let msg = self.message.trim().to_string();
        if msg.is_empty() {
            self.act(&["stash", "push", "-u"]);
        } else {
            self.act(&["stash", "push", "-u", "-m", &msg]);
            if self.notice.is_none() {
                self.message.clear();
            }
        }
    }

    /// Push the current branch, optionally pulling its upstream first.
    pub(super) fn push(&mut self, pull_first: bool) {
        let Some(info) = self.info() else { return };
        if self.job.is_some() {
            return;
        }
        let (root, upstream) = (info.root.clone(), info.upstream);
        let label = if pull_first { "Syncing…" } else { "Pushing…" };
        self.spawn(label, move || {
            if pull_first && upstream {
                // a diverged branch is merged; conflicts stop here, to be settled and synced again
                git(&root, &["pull", "--no-rebase", "--no-edit"]).map_err(|e| {
                    if e.contains("CONFLICT") || e.contains("conflict") || e.contains("Automatic merge failed") {
                        tr("The merge has conflicts. Resolve them, commit, then sync again.").to_string()
                    } else {
                        e
                    }
                })?;
            }
            if upstream {
                return git(&root, &["push"]);
            }
            let remotes = git(&root, &["remote"])?;
            let mut names = remotes.lines();
            let remote = match (names.next(), names.next()) {
                (Some(only), None) => only,
                _ => "origin",
            };
            git(&root, &["push", "-u", remote, "HEAD"])
        });
    }

    /// Creates the repository when there is none, commits what is there when there are no
    /// commits, then has the GitHub CLI create the remote repository and push.
    pub(super) fn publish_now(&mut self, name: String, private: bool) {
        let dir = self.dir.clone();
        self.spawn("Publishing…", move || {
            if git(&dir, &["rev-parse", "--show-toplevel"]).is_err() {
                git(&dir, &["init", "-b", "main"]).or_else(|_| git(&dir, &["init"]))?;
            }
            if git(&dir, &["rev-parse", "--verify", "-q", "HEAD"]).is_err() {
                git(&dir, &["add", "-A"])?;
                git(&dir, &["commit", "-m", "Initial commit"])?;
            }
            if let Err(e) = run(&dir, "gh", &["--version"]) {
                return Err(if e.contains("not found") { tr("GitHub CLI (gh) is not installed. Install it from cli.github.com, then run gh auth login.").to_string() } else { e });
            }
            run(&dir, "gh", &["repo", "create", &name, if private { "--private" } else { "--public" }, "--source", ".", "--remote", "origin", "--push"])
        });
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            match job.rx.try_recv() {
                Ok(r) => {
                    self.notice = r.err();
                    self.job = None;
                    self.force = true;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(200)),
            }
        }
        if self.force || self.last.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.load();
        }
    }
}

/// The diff of one change, for the staged side or the work tree. A file in conflict shows its
/// text, with the conflict markers picked out.
fn diff_of(root: &Path, c: &Change, staged: bool) -> FileDiff {
    if c.conflicted() {
        let text = std::fs::read_to_string(root.join(&c.path)).unwrap_or_default();
        let lines = text.lines().map(|l| (if l.starts_with("<<<<<<<") || l.starts_with("=======") || l.starts_with(">>>>>>>") { Kind::Hunk } else { Kind::Context }, l.to_string())).collect();
        return FileDiff { path: c.path.clone(), lines, binary: false };
    }
    let args: Vec<&str> = if staged {
        vec!["diff", "--cached", "--", &c.path]
    } else if c.untracked() {
        vec!["diff", "--no-index", "--", "/dev/null", &c.path]
    } else {
        vec!["diff", "--", &c.path]
    };
    // `--no-index` exits 1 when the files differ: the output is what counts
    let text = raw(root, "git", &args).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    parse_patch(&text).into_iter().next().unwrap_or(FileDiff { path: c.path.clone(), lines: Vec::new(), binary: false })
}

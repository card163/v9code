//! Source control: the git state of a project's folders, and a panel to stage, commit, branch,
//! stash, resolve conflicts, sync and publish. Git itself does the work: every operation is a
//! `git` (or `gh`) command. A project with several folders gets one view per folder.

use crate::ui::BoldText;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::diffview::{parse_patch, FileDiff, Kind};
use crate::i18n::{tr, trf};
use crate::icons::{self, Icon};
use crate::theme::Palette;

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Relative to the repository root.
    pub path: String,
    /// Index and work-tree status letters, as `git status --porcelain` gives them.
    pub x: char,
    pub y: char,
}

impl Change {
    /// Both sides changed the file (or one deleted what the other changed).
    pub fn conflicted(&self) -> bool {
        self.x == 'U' || self.y == 'U' || (self.x == 'A' && self.y == 'A') || (self.x == 'D' && self.y == 'D')
    }
    pub fn staged(&self) -> bool {
        !self.conflicted() && !matches!(self.x, ' ' | '?' | '!')
    }
    pub fn unstaged(&self) -> bool {
        !self.conflicted() && self.y != ' ' && self.y != '!'
    }
    pub fn untracked(&self) -> bool {
        self.x == '?'
    }
}

/// How the explorer marks a path, after VS Code's git decorations. Later variants outrank earlier
/// ones when a folder has to pick one colour for everything inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Deco {
    Ignored,
    Untracked,
    Added,
    Modified,
    Deleted,
    Conflict,
}

impl Deco {
    /// VS Code's `gitDecoration.*ResourceForeground` colours, for dark and light themes.
    pub fn color(self, dark: bool) -> egui::Color32 {
        let (d, l) = match self {
            Deco::Ignored => (0x8c8c8c, 0x8e8e90),
            Deco::Untracked => (0x73c991, 0x007100),
            Deco::Added => (0x81b88b, 0x587c0c),
            Deco::Modified => (0xe2c08d, 0x895503),
            Deco::Deleted => (0xc74e39, 0xad0707),
            Deco::Conflict => (0xe4676b, 0xad0707),
        };
        let c: u32 = if dark { d } else { l };
        egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
}

/// The decorations of one repository: a status for each changed file, the strongest status of
/// everything inside each folder (deleted files do not show on their folders), and the ignored paths.
#[derive(Debug, Clone, Default)]
pub struct Decos {
    files: HashMap<PathBuf, (Deco, char)>,
    dirs: HashMap<PathBuf, Deco>,
    ignored: HashSet<PathBuf>,
}

impl Decos {
    fn build(root: &Path, changes: &[Change], ignored: &[String]) -> Decos {
        let mut d = Decos::default();
        for c in changes {
            let (kind, letter) = if c.conflicted() {
                (Deco::Conflict, 'C')
            } else if c.x == '?' {
                (Deco::Untracked, 'U')
            } else if c.x == 'D' || c.y == 'D' {
                (Deco::Deleted, 'D')
            } else if c.x == 'R' || c.y == 'R' {
                (Deco::Untracked, 'R')
            } else if c.x == 'A' || c.y == 'A' {
                (Deco::Added, 'A')
            } else {
                (Deco::Modified, 'M')
            };
            let abs = root.join(&c.path);
            if kind != Deco::Deleted {
                for a in abs.ancestors().skip(1).take_while(|a| *a != root) {
                    let e = d.dirs.entry(a.to_path_buf()).or_insert(kind);
                    *e = (*e).max(kind);
                }
            }
            d.files.insert(abs, (kind, letter));
        }
        d.ignored = ignored.iter().map(|r| root.join(r.trim_end_matches('/'))).collect();
        d
    }

    /// The mark for a file or folder: its status and, for a file, the badge letter. Ignored paths
    /// include everything under an ignored folder.
    pub fn get(&self, path: &Path, dir: bool) -> Option<(Deco, Option<char>)> {
        if dir {
            if let Some(k) = self.dirs.get(path) {
                return Some((*k, None));
            }
        } else if let Some((k, l)) = self.files.get(path) {
            return Some((*k, Some(*l)));
        }
        if self.ignored.is_empty() {
            return None;
        }
        path.ancestors().any(|a| self.ignored.contains(a)).then_some((Deco::Ignored, None))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stash {
    /// `stash@{0}`
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub root: PathBuf,
    pub branch: String,
    pub upstream: bool,
    pub ahead: u32,
    pub behind: u32,
    pub has_commits: bool,
    pub has_remote: bool,
    /// A merge is under way (conflicts to settle, or a merge to commit).
    pub merging: bool,
    /// A rebase is under way (started outside; conflicts settle the same way).
    pub rebasing: bool,
    pub changes: Vec<Change>,
    /// Local branches, and remote ones that have no local branch yet.
    pub branches: Vec<String>,
    pub remote_branches: Vec<String>,
    pub stashes: Vec<Stash>,
    /// Ignored files and folders (folders end in `/`), relative to the repository root.
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Repo {
    #[default]
    Unknown,
    NoGit,
    /// The folder is gone.
    Missing,
    /// A folder that is not a repository yet.
    NoRepo,
    Found(Box<Info>),
}

/// Runs `prog` in `dir`; its output when it succeeds, else what it said on stderr.
fn run(dir: &Path, prog: &str, args: &[&str]) -> Result<String, String> {
    let out = raw(dir, prog, args)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        // git says some failures on stdout (a merge's CONFLICT lines) and the rest on stderr
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(match (err.is_empty(), said.is_empty()) {
            (_, true) => err,
            (true, false) => said,
            (false, false) => format!("{said}\n{err}"),
        })
    }
}

fn raw(dir: &Path, prog: &str, args: &[&str]) -> Result<std::process::Output, String> {
    // a GUI app starts with a short PATH: add where Homebrew and friends put git and gh
    #[cfg(not(windows))]
    let path = format!("{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin", std::env::var("PATH").unwrap_or_default());
    #[cfg(windows)]
    let path = std::env::var("PATH").unwrap_or_default();
    let mut cmd = Command::new(prog);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    cmd.args(args).current_dir(dir).env("PATH", path).env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true").env("LC_ALL", "C").stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{prog} not found")
        } else {
            e.to_string()
        }
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, "git", args)
}

/// Reads `git status --porcelain=v1 -b -z` into the branch line's facts and the changes.
fn parse_status(out: &str) -> (String, bool, u32, u32, Vec<Change>) {
    let mut branch = String::new();
    let (mut upstream, mut ahead, mut behind) = (false, 0, 0);
    let mut changes = Vec::new();
    let mut parts = out.split('\0');
    while let Some(entry) = parts.next() {
        if let Some(head) = entry.strip_prefix("## ") {
            let (name, rest) = match head.split_once(" [") {
                Some((n, r)) => (n, r.trim_end_matches(']')),
                None => (head, ""),
            };
            if let Some(n) = name.strip_prefix("No commits yet on ") {
                branch = n.to_string();
            } else if let Some((b, _)) = name.split_once("...") {
                branch = b.to_string();
                upstream = true;
            } else {
                branch = name.to_string();
            }
            for item in rest.split(", ") {
                if let Some(n) = item.strip_prefix("ahead ") {
                    ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = item.strip_prefix("behind ") {
                    behind = n.parse().unwrap_or(0);
                }
            }
            continue;
        }
        let mut chars = entry.chars();
        let (Some(x), Some(y)) = (chars.next(), chars.next()) else { continue };
        let path: String = entry.chars().skip(3).collect();
        if x == 'R' || x == 'C' {
            parts.next(); // the old name
        }
        if !path.is_empty() {
            changes.push(Change { path, x, y });
        }
    }
    (branch, upstream, ahead, behind, changes)
}

struct Job {
    rx: Receiver<Result<String, String>>,
    label: &'static str,
}

struct Publish {
    name: String,
    private: bool,
}

/// Something that needs a yes first.
#[derive(Clone)]
enum Confirm {
    Discard(String),
    DropStash(String),
    AbortMerge,
    AbortRebase,
    /// A branch to delete, and whether to force it (it is not merged).
    DeleteBranch(String, bool),
}

/// The source control state of one folder.
pub struct RepoView {
    idx: usize,
    dir: PathBuf,
    pub repo: Repo,
    message: String,
    /// The last failure, shown under the commit box.
    notice: Option<String>,
    /// The change whose diff the centre shows, and whether it is the staged one.
    selected: Option<(String, bool)>,
    diff: Option<FileDiff>,
    log: Vec<Commit>,
    last: Option<Instant>,
    force: bool,
    job: Option<Job>,
    publish: Option<Publish>,
    confirm: Option<Confirm>,
    new_branch: Option<String>,
    open: bool,
    conflicts_open: bool,
    staged_open: bool,
    changes_open: bool,
    stash_open: bool,
    history_open: bool,
    /// A file the user asked to open in the editor.
    open_request: Option<PathBuf>,
    decos: Decos,
}

impl RepoView {
    fn new(idx: usize, dir: PathBuf) -> RepoView {
        RepoView { idx, dir, repo: Repo::Unknown, message: String::new(), notice: None, selected: None, diff: None, log: Vec::new(), last: None, force: true, job: None, publish: None, confirm: None, new_branch: None, open: true, conflicts_open: true, staged_open: true, changes_open: true, stash_open: true, history_open: true, open_request: None, decos: Decos::default() }
    }

    fn name(&self) -> String {
        self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.dir.display().to_string())
    }

    fn info(&self) -> Option<&Info> {
        match &self.repo {
            Repo::Found(i) => Some(i),
            _ => None,
        }
    }

    fn load(&mut self) {
        self.force = false;
        self.last = Some(Instant::now());
        if !self.dir.is_dir() {
            self.repo = Repo::Missing;
            return;
        }
        let root = match git(&self.dir, &["rev-parse", "--show-toplevel"]) {
            Ok(r) => PathBuf::from(r.trim()),
            Err(e) => {
                self.repo = if e.contains("git not found") { Repo::NoGit } else { Repo::NoRepo };
                self.log.clear();
                self.diff = None;
                return;
            }
        };
        let status = git(&root, &["status", "--porcelain=v1", "-b", "-z", "--untracked-files=all"]).unwrap_or_default();
        let (branch, upstream, ahead, behind, mut changes) = parse_status(&status);
        changes.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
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
                None => {
                    self.selected = None;
                    self.diff = None;
                }
            }
        }
        let ignored: Vec<String> = git(&root, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]).unwrap_or_default().split('\0').filter(|r| !r.is_empty()).map(str::to_string).collect();
        self.decos = Decos::build(&root, &changes, &ignored);
        self.repo = Repo::Found(Box::new(Info { ignored, root, branch, upstream, ahead, behind, has_commits, has_remote, merging, rebasing, changes, branches, remote_branches, stashes }));
    }

    fn root(&self) -> Option<PathBuf> {
        self.info().map(|i| i.root.clone())
    }

    /// Runs a git command now; a failure becomes the notice.
    fn act(&mut self, args: &[&str]) {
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

    fn select(&mut self, c: &Change, staged: bool) {
        if let Some(root) = self.root() {
            self.diff = Some(diff_of(&root, c, staged));
            self.selected = Some((c.path.clone(), staged));
        }
    }

    fn init(&mut self) {
        self.notice = git(&self.dir, &["init", "-b", "main"]).or_else(|_| git(&self.dir, &["init"])).err();
        self.force = true;
    }

    fn commit(&mut self) {
        let Some(info) = self.info().cloned() else { return };
        if info.changes.iter().any(|c| c.conflicted()) {
            self.notice = Some(tr("Resolve the merge conflicts first.").to_string());
            return;
        }
        if !info.changes.iter().any(|c| c.staged()) {
            self.act(&["add", "-A"]);
            if self.notice.is_some() {
                return;
            }
        }
        let msg = self.message.trim().to_string();
        self.act(&["commit", "-m", &msg]);
        if self.notice.is_none() {
            self.message.clear();
        }
    }

    fn stash(&mut self) {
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

    fn sync(&mut self) {
        let Some(info) = self.info().cloned() else { return };
        let root = info.root.clone();
        self.spawn("Syncing…", move || {
            if info.upstream {
                // a diverged branch is merged; conflicts stop here, to be settled and synced again
                git(&root, &["pull", "--no-rebase", "--no-edit"]).map_err(|e| {
                    if e.contains("CONFLICT") || e.contains("conflict") || e.contains("Automatic merge failed") {
                        tr("The merge has conflicts. Resolve them, commit, then sync again.").to_string()
                    } else {
                        e
                    }
                })?;
                git(&root, &["push"])
            } else {
                git(&root, &["push", "-u", "origin", "HEAD"])
            }
        });
    }

    /// Creates the repository when there is none, commits what is there when there are no
    /// commits, then has the GitHub CLI create the remote repository and push.
    fn publish_now(&mut self, name: String, private: bool) {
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

    fn poll(&mut self, ctx: &egui::Context) {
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

    /// The commit box, the changes, the stashes and (when `history`) the log of this folder.
    fn body(&mut self, ui: &mut egui::Ui, p: &Palette, history: bool) {
        match self.repo.clone() {
            Repo::Unknown | Repo::Missing => {
                ui.label(RichText::new(tr("This folder was not found.")).color(p.weak));
            }
            Repo::NoGit => {
                ui.label(RichText::new(tr("Git is not installed on this computer.")).color(p.weak));
            }
            Repo::NoRepo => self.no_repo(ui, p),
            Repo::Found(info) => self.repo_view(ui, &info, p, history),
        }
        if let Some(job) = &self.job {
            ui.label(RichText::new(tr(job.label)).small().color(p.weak));
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).small().color(p.bad));
        }
    }

    fn no_repo(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(6.0);
        ui.label(RichText::new(tr("There is no Git repository in this folder. Initialize one to track changes with Git.")).color(p.weak));
        ui.add_space(6.0);
        if crate::ui::primary_button(ui, tr("Initialize repository"), self.job.is_none(), p) {
            self.init();
        }
        ui.add_space(6.0);
        ui.label(RichText::new(tr("Or publish this folder to a GitHub repository. It needs the GitHub CLI (gh), signed in.")).color(p.weak));
        ui.add_space(6.0);
        if crate::ui::primary_button(ui, tr("Publish to GitHub"), self.job.is_none(), p) {
            self.open_publish();
        }
    }

    fn open_publish(&mut self) {
        self.publish = Some(Publish { name: self.name(), private: true });
    }

    /// The branch row: click for the branches, a new branch, a merge.
    fn branch_row(&mut self, ui: &mut egui::Ui, info: &Info, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Switch branch"));
        ui.painter().rect(rect, 8.0, if resp.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        icons::paint(ui.painter(), Icon::Branch, egui::Rect::from_center_size(rect.left_center() + egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
        let dirty = if info.changes.is_empty() { "" } else { "*" };
        let name = if info.branch.is_empty() { "—".to_string() } else { format!("{}{}", info.branch, dirty) };
        let mut x = rect.left() + 32.0;
        let galley = ui.painter().layout_no_wrap(name, egui::FontId::proportional(14.0), p.text);
        let w = galley.size().x;
        ui.painter().galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, p.text);
        x += w + 8.0;
        if info.ahead > 0 || info.behind > 0 {
            ui.painter().text(egui::pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, format!("↑{} ↓{}", info.ahead, info.behind), egui::FontId::proportional(12.0), p.weak);
        }
        icons::paint(ui.painter(), Icon::ChevronDown, egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(14.0, 14.0)), p.weak);
        if info.has_remote {
            let r = egui::Rect::from_center_size(rect.right_center() - egui::vec2(42.0, 0.0), egui::vec2(22.0, 22.0));
            let b = ui.interact(r, ui.make_persistent_id(("scm_sync", self.idx)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Sync"));
            if b.hovered() {
                ui.painter().rect_filled(r, 5.0, p.line);
            }
            icons::paint(ui.painter(), Icon::Refresh, r, p.text);
            if b.clicked() && self.job.is_none() {
                self.sync();
            }
        }
        let (mut checkout, mut merge, mut create, mut delete) = (None::<String>, None::<String>, false, None::<String>);
        egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_START).show(|ui| {
            ui.set_min_width(220.0);
            if ui.button(tr("Create new branch…")).clicked() {
                create = true;
                ui.close();
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for b in &info.branches {
                    if ui.selectable_label(*b == info.branch, b).clicked() {
                        checkout = Some(b.clone());
                        ui.close();
                    }
                }
                for b in &info.remote_branches {
                    if ui.selectable_label(false, RichText::new(format!("{b}  ☁")).color(p.weak)).clicked() {
                        checkout = Some(b.clone());
                        ui.close();
                    }
                }
            });
            let others: Vec<&String> = info.branches.iter().filter(|b| **b != info.branch).collect();
            if !others.is_empty() && !info.changes.iter().any(|c| c.conflicted()) {
                ui.separator();
                ui.menu_button(tr("Merge branch into current"), |ui| {
                    for b in &others {
                        if ui.button(*b).clicked() {
                            merge = Some((*b).clone());
                            ui.close();
                        }
                    }
                });
                ui.menu_button(tr("Delete branch"), |ui| {
                    for b in &others {
                        if ui.button(*b).clicked() {
                            delete = Some((*b).clone());
                            ui.close();
                        }
                    }
                });
            }
        });
        if create {
            self.new_branch = Some(String::new());
        }
        if let Some(b) = checkout {
            if b != info.branch {
                self.act(&["checkout", &b]);
            }
        }
        if let Some(b) = merge {
            self.act(&["merge", "--no-edit", &b]);
        }
        if let Some(b) = delete {
            self.confirm = Some(Confirm::DeleteBranch(b, false));
        }
    }

    fn repo_view(&mut self, ui: &mut egui::Ui, info: &Info, p: &Palette, history: bool) {
        ui.spacing_mut().item_spacing.y = 8.0;
        self.branch_row(ui, info, p);
        let conflicts: Vec<&Change> = info.changes.iter().filter(|c| c.conflicted()).collect();
        if info.merging {
            ui.horizontal(|ui| {
                ui.label(RichText::new(if conflicts.is_empty() { tr("Merge ready to commit") } else { tr("Merge in progress") }).small().color(p.warn_line));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(tr("Abort merge")).clicked() {
                        self.confirm = Some(Confirm::AbortMerge);
                    }
                });
            });
        }
        if info.rebasing {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("Rebase in progress")).small().color(p.warn_line));
                if ui.add_enabled(conflicts.is_empty(), egui::Button::new(tr("Continue")).small()).clicked() {
                    self.act(&["rebase", "--continue"]);
                }
                if ui.small_button(tr("Skip")).clicked() {
                    self.act(&["rebase", "--skip"]);
                }
                if ui.small_button(tr("Abort rebase")).clicked() {
                    self.confirm = Some(Confirm::AbortRebase);
                }
            });
        }
        // the message and the commit button
        let edit = ui.add(egui::TextEdit::multiline(&mut self.message).desired_rows(3).desired_width(f32::INFINITY).hint_text(tr("Message (Cmd+Enter to commit)")));
        let can = !self.message.trim().is_empty() && !info.changes.is_empty() && self.job.is_none();
        let quick = edit.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if (crate::ui::primary_button(ui, tr("Commit"), can, p) || quick) && can {
            self.commit();
        }
        if !info.changes.is_empty() && !info.merging && info.has_commits && ui.add(egui::Button::new(tr("Stash changes")).min_size(egui::vec2(ui.available_width(), 32.0))).on_hover_text(tr("Put the changes aside, the message names the stash")).clicked() {
            self.stash();
        }
        if !info.has_remote && info.has_commits && ui.add(egui::Button::new(tr("Publish to GitHub")).min_size(egui::vec2(ui.available_width(), 32.0))).clicked() && self.job.is_none() {
            self.open_publish();
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        if !conflicts.is_empty() {
            let mut open = self.conflicts_open;
            section(ui, &mut open, tr("Merge conflicts"), conflicts.len(), None, p);
            self.conflicts_open = open;
            if open {
                for c in conflicts {
                    self.row(ui, c, false, p);
                }
            }
        }
        let staged: Vec<&Change> = info.changes.iter().filter(|c| c.staged()).collect();
        let work: Vec<&Change> = info.changes.iter().filter(|c| c.unstaged()).collect();
        if !staged.is_empty() {
            let mut open = self.staged_open;
            if section(ui, &mut open, tr("Staged changes"), staged.len(), Some((Icon::Minus, tr("Unstage all"))), p) {
                self.act(&["reset", "-q"]);
            }
            self.staged_open = open;
            if open {
                for c in staged {
                    self.row(ui, c, true, p);
                }
            }
        }
        if !work.is_empty() || info.changes.is_empty() {
            let mut open = self.changes_open;
            if section(ui, &mut open, tr("Changes"), work.len(), Some((Icon::Plus, tr("Stage all"))), p) {
                self.act(&["add", "-A"]);
            }
            self.changes_open = open;
            if open {
                if work.is_empty() {
                    ui.label(RichText::new(tr("No changes.")).small().color(p.weak));
                }
                for c in work {
                    self.row(ui, c, false, p);
                }
            }
        }
        if !info.stashes.is_empty() {
            let mut open = self.stash_open;
            section(ui, &mut open, tr("Stashes"), info.stashes.len(), None, p);
            self.stash_open = open;
            if open {
                for s in &info.stashes {
                    self.stash_row(ui, s, p);
                }
            }
        }
        if history && !self.log.is_empty() {
            let mut open = self.history_open;
            section(ui, &mut open, tr("History"), self.log.len(), None, p);
            self.history_open = open;
            if open {
                let n = self.log.len();
                for (i, c) in self.log.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
                    resp.on_hover_text(format!("{} · {} · {}", c.hash, c.author, c.when));
                    let x = rect.left() + 14.0;
                    let stroke = egui::Stroke::new(1.5, p.accent.gamma_multiply(0.6));
                    ui.painter().line_segment([egui::pos2(x, if i == 0 { rect.center().y } else { rect.top() }), egui::pos2(x, if i + 1 == n { rect.center().y } else { rect.bottom() })], stroke);
                    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 4.0, p.accent);
                    let clip = ui.painter().with_clip_rect(rect.shrink2(egui::vec2(4.0, 0.0)));
                    clip.text(egui::pos2(rect.left() + 28.0, rect.center().y), egui::Align2::LEFT_CENTER, &c.subject, egui::TextStyle::Body.resolve(ui.style()), p.text);
                }
            }
        }
    }

    fn stash_row(&mut self, ui: &mut egui::Ui, s: &Stash, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
        }
        let hovered = resp.hovered() || resp.contains_pointer();
        let right = if hovered { rect.right() - 84.0 } else { rect.right() - 6.0 };
        let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y)));
        // "On main: message" or "WIP on main: abc123 subject"
        clip.text(egui::pos2(rect.left() + 12.0, rect.center().y), egui::Align2::LEFT_CENTER, &s.text, egui::TextStyle::Body.resolve(ui.style()), p.text);
        resp.on_hover_text(&s.name);
        if hovered {
            let mut x = rect.right() - 14.0;
            let mut button = |ui: &mut egui::Ui, icon: Icon, tip: &str| -> bool {
                let r = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(22.0, 22.0));
                x -= 24.0;
                let b = ui.interact(r, ui.make_persistent_id(("scm_stash", &s.name, tip)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
                if b.hovered() {
                    ui.painter().rect_filled(r, 5.0, p.line);
                }
                icons::paint(ui.painter(), icon, r, p.text);
                b.clicked()
            };
            if button(ui, Icon::Trash, tr("Drop stash")) {
                self.confirm = Some(Confirm::DropStash(s.name.clone()));
            }
            if button(ui, Icon::ArrowDown, tr("Pop stash: apply it and remove it")) {
                self.act(&["stash", "pop", &s.name]);
            }
            if button(ui, Icon::Copy, tr("Apply stash and keep it")) {
                self.act(&["stash", "apply", &s.name]);
            }
        }
    }

    fn row(&mut self, ui: &mut egui::Ui, c: &Change, staged: bool, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let selected = self.selected.as_ref().is_some_and(|(s, st)| *s == c.path && *st == staged);
        if selected {
            ui.painter().rect_filled(rect, 6.0, p.bubble);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
        }
        let (name, dir) = match c.path.rsplit_once('/') {
            Some((d, n)) => (n, d),
            None => (c.path.as_str(), ""),
        };
        crate::code::paint_file_icon_sized(ui.painter(), name, egui::pos2(rect.left() + 14.0, rect.center().y), p, 24.0);
        let letter = if c.conflicted() {
            '!'
        } else {
            match if staged { c.x } else { c.y } {
                '?' => 'U',
                l => l,
            }
        };
        let color = match letter {
            'M' => p.warn_line,
            'A' | 'U' => p.ok,
            'D' | '!' => p.bad,
            _ => p.accent,
        };
        let hovered = resp.hovered() || resp.contains_pointer();
        let right = if hovered { rect.right() - 84.0 } else { rect.right() - 22.0 };
        let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y)));
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = clip.layout_no_wrap(name.to_string(), font, if letter == 'D' { p.weak } else { p.text });
        let w = galley.size().x;
        clip.galley(egui::pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
        if !dir.is_empty() {
            clip.text(egui::pos2(rect.left() + 28.0 + w + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, dir, egui::TextStyle::Small.resolve(ui.style()), p.weak);
        }
        ui.painter().text(egui::pos2(rect.right() - 10.0, rect.center().y), egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(12.5), color);
        if resp.clicked() {
            self.select(c, staged);
        }
        let path = c.path.clone();
        if c.conflicted() {
            let mut pick: Option<&str> = None;
            resp.context_menu(|ui| {
                if ui.button(tr("Accept current change (ours)")).clicked() {
                    pick = Some("--ours");
                    ui.close();
                }
                if ui.button(tr("Accept incoming change (theirs)")).clicked() {
                    pick = Some("--theirs");
                    ui.close();
                }
                if ui.button(tr("Mark as resolved")).clicked() {
                    pick = Some("");
                    ui.close();
                }
            });
            match pick {
                Some("") => self.act(&["add", "--", &path]),
                Some(side) => {
                    self.act(&["checkout", side, "--", &path]);
                    if self.notice.is_none() {
                        self.act(&["add", "--", &path]);
                    }
                }
                None => {}
            }
        }
        if hovered {
            let mut x = rect.right() - 36.0;
            let mut button = |ui: &mut egui::Ui, icon: Icon, tip: &str| -> bool {
                let r = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(22.0, 22.0));
                x -= 24.0;
                let b = ui.interact(r, ui.make_persistent_id(("scm_btn", &c.path, staged, tip)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
                if b.hovered() {
                    ui.painter().rect_filled(r, 5.0, p.line);
                }
                icons::paint(ui.painter(), icon, r, p.text);
                b.clicked()
            };
            if c.conflicted() {
                if button(ui, Icon::Check, tr("Mark as resolved")) {
                    self.act(&["add", "--", &path]);
                }
            } else if staged {
                if button(ui, Icon::Minus, tr("Unstage")) {
                    self.act(&["reset", "-q", "--", &path]);
                }
            } else {
                if button(ui, Icon::Plus, tr("Stage")) {
                    self.act(&["add", "--", &path]);
                }
                if button(ui, Icon::Undo, tr("Discard changes")) {
                    self.confirm = Some(Confirm::Discard(path.clone()));
                }
            }
            if c.y != 'D' && c.x != 'D' && button(ui, Icon::File, tr("Open file")) {
                if let Some(root) = self.root() {
                    self.open_request = Some(root.join(&path));
                }
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(what) = self.confirm.clone() {
            let (mut go, mut cancel) = (false, false);
            let (title, text, button) = match &what {
                Confirm::Discard(path) => (tr("Discard changes"), trf("Discard changes to {}? This cannot be undone.", &[path]), tr("Discard")),
                Confirm::DropStash(name) => (tr("Drop stash"), trf("Drop {}? This cannot be undone.", &[name]), tr("Drop")),
                Confirm::AbortMerge => (tr("Abort merge"), tr("Abort the merge and go back to before it?").to_string(), tr("Abort merge")),
                Confirm::AbortRebase => (tr("Abort rebase"), tr("Abort the rebase and go back to before it?").to_string(), tr("Abort rebase")),
                Confirm::DeleteBranch(b, false) => (tr("Delete branch"), trf("Delete the branch {}?", &[b]), tr("Delete")),
                Confirm::DeleteBranch(b, true) => (tr("Delete branch"), trf("{} is not fully merged. Delete it anyway? Its commits may be lost.", &[b]), tr("Delete")),
            };
            egui::Window::new(title).id(egui::Id::NULL.with(("scm_confirm", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(text);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(button).clicked() {
                        go = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                match what {
                    Confirm::Discard(path) => {
                        if let Some(info) = self.info().cloned() {
                            if info.changes.iter().any(|c| c.path == path && c.untracked()) {
                                self.notice = std::fs::remove_file(info.root.join(&path)).err().map(|e| e.to_string());
                                self.force = true;
                            } else {
                                self.act(&["restore", "--source=HEAD", "--staged", "--worktree", "--", &path]);
                            }
                        }
                    }
                    Confirm::DropStash(name) => self.act(&["stash", "drop", &name]),
                    Confirm::AbortMerge => self.act(&["merge", "--abort"]),
                    Confirm::AbortRebase => self.act(&["rebase", "--abort"]),
                    Confirm::DeleteBranch(b, force) => {
                        self.act(&["branch", if force { "-D" } else { "-d" }, &b]);
                        // git refuses an unmerged branch: ask again before forcing it
                        if !force && self.notice.as_deref().is_some_and(|n| n.contains("not fully merged")) {
                            self.notice = None;
                            self.confirm = Some(Confirm::DeleteBranch(b, true));
                            return;
                        }
                    }
                }
            }
            if go || cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.confirm = None;
            }
        }
        if let Some(mut name) = self.new_branch.take() {
            let (mut go, mut cancel) = (false, false);
            egui::Window::new(tr("Create new branch…")).id(egui::Id::NULL.with(("scm_branch", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(300.0);
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY).hint_text(tr("Branch name")));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !name.trim().is_empty() {
                    go = true;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!name.trim().is_empty(), egui::Button::new(tr("Create"))).clicked() {
                        go = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                self.act(&["checkout", "-b", name.trim()]);
            } else if !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.new_branch = Some(name);
            }
        }
        if let Some(mut pubs) = self.publish.take() {
            let (mut go, mut cancel) = (false, false);
            egui::Window::new(tr("Publish to GitHub")).id(egui::Id::NULL.with(("scm_publish", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(tr("Repository name")).small().color(p.weak));
                ui.add(egui::TextEdit::singleline(&mut pubs.name).desired_width(f32::INFINITY));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut pubs.private, true, tr("Private"));
                    ui.selectable_value(&mut pubs.private, false, tr("Public"));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!pubs.name.trim().is_empty(), egui::Button::new(tr("Publish"))).clicked() {
                        go = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                self.publish_now(pubs.name.trim().to_string(), pubs.private);
            } else if !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.publish = Some(pubs);
            }
        }
    }
}

/// The source control of a project: one view for each of its folders.
#[derive(Default)]
pub struct Scm {
    dirs: Vec<PathBuf>,
    views: Vec<RepoView>,
    /// The folder whose history shows (with several folders).
    active: usize,
    /// A file the user asked to open in the editor.
    pub open_request: Option<PathBuf>,
}

impl Scm {
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if self.dirs != dirs {
            self.views = dirs.iter().cloned().enumerate().map(|(i, d)| RepoView::new(i, d)).collect();
            self.dirs = dirs;
            self.active = 0;
        }
    }

    /// The number shown on the mode switch: files with changes, over all folders.
    pub fn change_count(&self) -> usize {
        self.views.iter().filter_map(|v| v.info()).map(|i| i.changes.len()).sum()
    }

    /// The branch the first folder is on, when it is a repository.
    pub fn branch(&self) -> Option<String> {
        self.views.iter().find_map(|v| v.info()).map(|i| i.branch.clone()).filter(|b| !b.is_empty())
    }

    /// Keeps the git state fresh while only the explorer is on screen.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for v in &mut self.views {
            v.poll(ctx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
    }

    /// The git mark of a path in the explorer, if its folder is a repository that has one.
    pub fn decoration(&self, path: &Path, dir: bool) -> Option<(Deco, Option<char>)> {
        self.views.iter().find(|v| path.starts_with(&v.dir)).and_then(|v| v.decos.get(path, dir))
    }

    pub fn refresh(&mut self) {
        for v in &mut self.views {
            v.force = true;
        }
    }

    /// Left: the folders' repositories and their changes.
    pub fn sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        for v in &mut self.views {
            v.poll(&ctx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        let many = self.views.len() > 1;
        let active = self.active.min(self.views.len().saturating_sub(1));
        let mut pick = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let style = ui.style_mut();
            for text in [egui::TextStyle::Body, egui::TextStyle::Button] {
                style.text_styles.insert(text, egui::FontId::proportional(14.0));
            }
            style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
            style.spacing.item_spacing.y = 4.0;
            style.visuals.widgets.hovered.expansion = 0.0;
            style.visuals.widgets.active.expansion = 0.0;
            if many {
                // the repositories: a row each, the chosen one owns the history below
                ui.label(RichText::new(tr("Repositories")).small().bold().color(p.weak));
                for (i, v) in self.views.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(v.dir.display().to_string());
                    if i == active {
                        ui.painter().rect_filled(rect, 6.0, p.bubble);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                    }
                    icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(14.0, 0.0), egui::vec2(15.0, 15.0)), p.weak);
                    let right = match v.info() {
                        Some(info) => {
                            let n = info.changes.len();
                            let counts = if info.ahead > 0 || info.behind > 0 { format!("  ↑{} ↓{}", info.ahead, info.behind) } else { String::new() };
                            format!("{}{}{}", info.branch, if n > 0 { "*" } else { "" }, counts)
                        }
                        None => String::new(),
                    };
                    let rg = ui.painter().layout_no_wrap(right, egui::FontId::proportional(12.0), p.weak);
                    let rw = rg.size().x;
                    ui.painter().galley(egui::pos2(rect.right() - 8.0 - rw, rect.center().y - rg.size().y / 2.0), rg, p.weak);
                    let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - rw - 14.0, rect.max.y)));
                    clip.text(egui::pos2(rect.left() + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, v.name(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                    if resp.clicked() {
                        pick = Some(i);
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Changes")).small().bold().color(p.weak));
            }
            for (i, v) in self.views.iter_mut().enumerate() {
                if many {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                    }
                    icons::paint(ui.painter(), if v.open { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(rect.left() + 10.0, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
                    ui.painter().text(egui::pos2(rect.left() + 24.0, rect.center().y), egui::Align2::LEFT_CENTER, v.name(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                    if resp.clicked() {
                        v.open = !v.open;
                    }
                    if !v.open {
                        continue;
                    }
                }
                ui.scope(|ui| v.body(ui, p, i == active));
                if many {
                    ui.add_space(6.0);
                }
            }
        });
        if let Some(i) = pick {
            self.active = i;
        }
        for v in &mut self.views {
            v.dialogs(&ctx, p);
            if let Some(f) = v.open_request.take() {
                self.open_request = Some(f);
            }
        }
    }

    /// Centre: what differs in the chosen file. Choosing in one folder lets go of the others.
    pub fn panel(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // only one change is chosen at a time: the one chosen last stays
        let chosen: Vec<usize> = self.views.iter().enumerate().filter(|(_, v)| v.selected.is_some()).map(|(i, _)| i).collect();
        if chosen.len() > 1 {
            let keep = self.active.min(self.views.len() - 1);
            let keep = if chosen.contains(&keep) { keep } else { chosen[0] };
            for i in chosen {
                if i != keep {
                    self.views[i].selected = None;
                    self.views[i].diff = None;
                }
            }
        }
        let Some(v) = self.views.iter().find(|v| v.selected.is_some()) else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(tr("Select a change to see what differs.")).color(p.weak));
            });
            return;
        };
        if let (Some((path, staged)), Some(diff)) = (&v.selected, &v.diff) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(path).bold());
                let count = |k: Kind| diff.lines.iter().filter(|(l, _)| *l == k).count();
                ui.label(RichText::new(format!("+{}", count(Kind::Add))).color(p.ok).bold());
                ui.label(RichText::new(format!("-{}", count(Kind::Del))).color(p.bad).bold());
                if *staged {
                    ui.label(RichText::new(tr("Staged changes")).small().color(p.weak));
                }
            });
            ui.add_space(6.0);
            if diff.lines.is_empty() && !diff.binary {
                ui.label(RichText::new(tr("No differences.")).color(p.weak));
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| crate::ui::diff_lines(ui, diff, p));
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

/// A section title with its fold chevron, a count and one action. True when the action is clicked.
fn section(ui: &mut egui::Ui, open: &mut bool, title: &str, count: usize, action: Option<(Icon, &str)>, p: &Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
    }
    icons::paint(ui.painter(), if *open { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(rect.left() + 10.0, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
    let galley = ui.painter().layout_no_wrap(title.to_string(), egui::TextStyle::Body.resolve(ui.style()), p.text);
    let w = galley.size().x;
    ui.painter().galley(egui::pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    let number = ui.painter().layout_no_wrap(count.to_string(), egui::TextStyle::Small.resolve(ui.style()), p.text);
    let size = egui::vec2((number.size().x + 10.0).max(22.0), 18.0);
    let badge = egui::Rect::from_center_size(egui::pos2(rect.left() + 30.0 + w + size.x / 2.0, rect.center().y), size);
    ui.painter().rect_filled(badge, 9.0, p.accent.gamma_multiply(0.28));
    ui.painter().galley(badge.center() - number.size() / 2.0, number, p.text);
    let mut clicked = false;
    let mut toggled = resp.clicked();
    if let Some((icon, tip)) = action {
        if resp.hovered() || resp.contains_pointer() {
            let r = egui::Rect::from_center_size(egui::pos2(rect.right() - 14.0, rect.center().y), egui::vec2(22.0, 22.0));
            let b = ui.interact(r, ui.make_persistent_id(("scm_section", title)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
            if b.hovered() {
                ui.painter().rect_filled(r, 5.0, p.line);
            }
            icons::paint(ui.painter(), icon, r, p.text);
            clicked = b.clicked();
            if clicked {
                toggled = false;
            }
        }
    }
    if toggled {
        *open = !*open;
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorations_colour_files_and_bubble_to_folders() {
        let ch = |path: &str, x, y| Change { path: path.into(), x, y };
        let root = Path::new("/r");
        let d = Decos::build(root, &[ch("src/a.rs", ' ', 'M'), ch("src/deep/b.rs", '?', '?'), ch("gone/c.rs", ' ', 'D'), ch("src/x.rs", 'U', 'U')], &["target/".into(), "log.txt".into()]);
        assert_eq!(d.get(Path::new("/r/src/a.rs"), false), Some((Deco::Modified, Some('M'))));
        assert_eq!(d.get(Path::new("/r/src/deep"), true), Some((Deco::Untracked, None)));
        // the conflict outranks the modification inside `src`
        assert_eq!(d.get(Path::new("/r/src"), true), Some((Deco::Conflict, None)));
        // a deleted file does not mark its folder
        assert_eq!(d.get(Path::new("/r/gone"), true), None);
        assert_eq!(d.get(Path::new("/r/target/debug/x"), false), Some((Deco::Ignored, None)));
        assert_eq!(d.get(Path::new("/r/log.txt"), false), Some((Deco::Ignored, None)));
        assert_eq!(d.get(Path::new("/r/clean.rs"), false), None);
    }

    #[test]
    fn status_gives_branch_counts_and_changes() {
        let out = "## main...origin/main [ahead 2, behind 1]\0 M src/a.rs\0A  b.rs\0R  new.rs\0old.rs\0?? c.txt\0UU d.txt\0";
        let (branch, upstream, ahead, behind, changes) = parse_status(out);
        assert_eq!((branch.as_str(), upstream, ahead, behind), ("main", true, 2, 1));
        assert_eq!(changes.len(), 5);
        assert!(changes[0].unstaged() && !changes[0].staged());
        assert!(changes[1].staged() && !changes[1].unstaged());
        assert_eq!(changes[2].path, "new.rs");
        assert!(changes[3].untracked() && changes[3].unstaged());
        assert!(changes[4].conflicted() && !changes[4].staged() && !changes[4].unstaged());
    }

    #[test]
    fn a_repository_without_commits_or_upstream() {
        let (branch, upstream, ..) = parse_status("## No commits yet on main\0?? x\0");
        assert_eq!((branch.as_str(), upstream), ("main", false));
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("v9scm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ready(dir: &Path) -> RepoView {
        let mut v = RepoView::new(0, dir.to_path_buf());
        v.init();
        let _ = git(dir, &["config", "user.email", "t@example.com"]);
        let _ = git(dir, &["config", "user.name", "T"]);
        v.load();
        v
    }

    fn commit_all(v: &mut RepoView, msg: &str) {
        v.message = msg.into();
        v.commit();
        assert!(v.notice.is_none(), "{:?}", v.notice);
        v.load();
    }

    #[test]
    fn init_stage_commit_and_see_the_log() {
        let dir = temp("basic");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut v = RepoView::new(0, dir.clone());
        v.load();
        assert_eq!(v.repo, Repo::NoRepo);
        let mut v = ready(&dir);
        assert!(v.info().unwrap().changes[0].untracked());
        commit_all(&mut v, "first");
        assert_eq!(v.log.len(), 1);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        v.load();
        let c = v.info().unwrap().changes[0].clone();
        v.select(&c, false);
        assert!(v.diff.as_ref().unwrap().lines.iter().any(|(k, l)| *k == Kind::Add && l == "two"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn branches_switch_and_a_merge_conflict_is_settled() {
        let dir = temp("merge");
        std::fs::write(dir.join("a.txt"), "base\n").unwrap();
        let mut v = ready(&dir);
        commit_all(&mut v, "base");
        let main = v.info().unwrap().branch.clone();
        v.act(&["checkout", "-b", "side"]);
        std::fs::write(dir.join("a.txt"), "side\n").unwrap();
        commit_all(&mut v, "side change");
        v.act(&["checkout", &main]);
        std::fs::write(dir.join("a.txt"), "main\n").unwrap();
        commit_all(&mut v, "main change");
        assert_eq!(v.info().unwrap().branches.len(), 2);
        v.act(&["merge", "--no-edit", "side"]);
        v.load();
        let info = v.info().unwrap().clone();
        assert!(info.merging);
        let c = info.changes.iter().find(|c| c.conflicted()).unwrap().clone();
        v.select(&c, false);
        assert!(v.diff.as_ref().unwrap().lines.iter().any(|(k, _)| *k == Kind::Hunk));
        // committing is refused until it is settled
        v.message = "merge".into();
        v.commit();
        assert!(v.notice.is_some());
        v.act(&["checkout", "--theirs", "--", "a.txt"]);
        v.act(&["add", "--", "a.txt"]);
        v.load();
        commit_all(&mut v, "merge");
        assert!(!v.info().unwrap().merging);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "side\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_a_branch_asks_again_when_it_is_not_merged() {
        let dir = temp("delete");
        std::fs::write(dir.join("a.txt"), "base\n").unwrap();
        let mut v = ready(&dir);
        commit_all(&mut v, "base");
        let main = v.info().unwrap().branch.clone();
        v.act(&["checkout", "-b", "side"]);
        std::fs::write(dir.join("a.txt"), "side\n").unwrap();
        commit_all(&mut v, "side");
        v.act(&["checkout", &main]);
        v.load();
        v.act(&["branch", "-d", "side"]);
        assert!(v.notice.as_deref().is_some_and(|n| n.contains("not fully merged")), "{:?}", v.notice);
        v.act(&["branch", "-D", "side"]);
        v.load();
        assert_eq!(v.info().unwrap().branches, vec![main]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_merges_a_diverged_branch_and_stops_on_conflict() {
        let base = temp("sync");
        let remote = base.join("remote.git");
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "--bare", "-b", "main"]).unwrap();
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("f.txt"), "base\n").unwrap();
        let mut va = ready(&a);
        commit_all(&mut va, "base");
        va.act(&["remote", "add", "origin", remote.to_str().unwrap()]);
        va.act(&["push", "-u", "origin", "HEAD"]);
        git(&base, &["clone", remote.to_str().unwrap(), "b"]).unwrap();
        let _ = git(&b, &["config", "user.email", "t@example.com"]);
        let _ = git(&b, &["config", "user.name", "T"]);
        // b changes the same line and pushes; a changes it too, locally
        std::fs::write(b.join("f.txt"), "from b\n").unwrap();
        git(&b, &["commit", "-am", "b"]).unwrap();
        git(&b, &["push"]).unwrap();
        std::fs::write(a.join("f.txt"), "from a\n").unwrap();
        va.load();
        commit_all(&mut va, "a");
        va.sync();
        while va.job.is_some() {
            std::thread::sleep(Duration::from_millis(50));
            let r = va.job.as_ref().unwrap().rx.try_recv();
            if let Ok(r) = r {
                va.notice = r.err();
                va.job = None;
            }
        }
        assert!(va.notice.as_deref().is_some_and(|n| n.contains("conflicts")), "{:?}", va.notice);
        va.load();
        assert!(va.info().unwrap().merging);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stash_puts_changes_aside_and_pop_brings_them_back() {
        let dir = temp("stash");
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        let mut v = ready(&dir);
        commit_all(&mut v, "base");
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("new.txt"), "n\n").unwrap();
        v.message = "wip".into();
        v.load();
        v.stash();
        assert!(v.notice.is_none(), "{:?}", v.notice);
        v.load();
        assert!(v.info().unwrap().changes.is_empty());
        assert_eq!(v.info().unwrap().stashes.len(), 1);
        v.act(&["stash", "pop", "stash@{0}"]);
        v.load();
        assert!(v.info().unwrap().stashes.is_empty());
        assert_eq!(v.info().unwrap().changes.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

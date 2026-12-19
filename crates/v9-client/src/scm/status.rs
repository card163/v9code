//! What git says about a repository: the changes, branches, commits and stashes.

use super::*;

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

/// Reads `git status --porcelain=v1 -b -z` into the branch line's facts and the changes.
pub(super) fn parse_status(out: &str) -> (String, bool, u32, u32, Vec<Change>) {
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

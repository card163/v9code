//! How the explorer marks paths after git: colours and badge letters.

use super::*;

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
    pub(super) fn build(root: &Path, changes: &[Change], ignored: &[String]) -> Decos {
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

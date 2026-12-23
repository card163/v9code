//! Which blocks are folded, and what that does to the rows: folded lines take no row, so a line
//! is no longer at `line * line height`. Plain bookkeeping; nothing here knows the window.

use super::*;

/// The folded blocks of a file, in text order, none inside another.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Folds {
    list: Vec<FoldRange>,
}

impl Folds {
    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn len_of(f: &FoldRange) -> usize {
        (f.last - f.first + 1) as usize
    }

    /// Whether `line` is folded away.
    pub(super) fn hidden(&self, line: usize) -> bool {
        let at = self.list.partition_point(|f| (f.last as usize) < line);
        self.list.get(at).is_some_and(|f| f.first as usize <= line)
    }

    /// The fold under the line `open`, which shows it.
    pub(super) fn at_open(&self, open: usize) -> Option<&FoldRange> {
        let at = self.list.partition_point(|f| (f.open as usize) < open);
        self.list.get(at).filter(|f| f.open as usize == open)
    }

    /// The fold whose hidden lines end just above `line`: the line that shows its closing bracket.
    pub(super) fn closing(&self, line: usize) -> Option<&FoldRange> {
        self.list.iter().find(|f| f.last as usize + 1 == line)
    }

    /// The fold that hides `line`.
    pub(super) fn container(&self, line: usize) -> Option<&FoldRange> {
        let at = self.list.partition_point(|f| (f.last as usize) < line);
        self.list.get(at).filter(|f| f.first as usize <= line)
    }

    /// The row `line` is shown on: the lines before it that are not folded away. A folded line
    /// has the row of the line that follows the fold.
    pub(super) fn row(&self, line: usize) -> usize {
        let hidden: usize = self.list.iter().take_while(|f| (f.first as usize) < line).map(|f| Self::len_of(f).min(line - f.first as usize)).sum();
        line - hidden
    }

    /// `row(line)` of every line below `lines`, in one pass.
    pub(super) fn rows(&self, lines: usize) -> Vec<u32> {
        let mut out = Vec::with_capacity(lines);
        let (mut hidden, mut next) = (0usize, 0usize);
        for line in 0..lines {
            while let Some(f) = self.list.get(next).filter(|f| (f.last as usize) < line) {
                hidden += Self::len_of(f);
                next += 1;
            }
            let at = match self.list.get(next) {
                Some(f) if f.first as usize <= line => f.first as usize,
                _ => line,
            };
            out.push((at - hidden) as u32);
        }
        out
    }

    /// The line shown on row `row`.
    pub(super) fn line(&self, row: usize) -> usize {
        let mut line = row;
        for f in &self.list {
            if f.first as usize <= line {
                line += Self::len_of(f);
            } else {
                break;
            }
        }
        line
    }

    /// Folds `range`, replacing the folds it holds; nothing happens when it is already inside one.
    pub(super) fn add(&mut self, range: FoldRange) {
        if self.list.iter().any(|f| f.first <= range.first && range.last <= f.last) {
            return;
        }
        self.list.retain(|f| !(range.first <= f.first && f.last <= range.last));
        let at = self.list.partition_point(|f| f.first < range.first);
        self.list.insert(at, range);
    }

    /// Opens the fold under the line `open`; false when there is none.
    pub(super) fn remove_open(&mut self, open: usize) -> bool {
        let before = self.list.len();
        self.list.retain(|f| f.open as usize != open);
        self.list.len() != before
    }

    /// Opens every fold that hides `line`; true when one did.
    pub(super) fn reveal(&mut self, line: usize) -> bool {
        let before = self.list.len();
        self.list.retain(|f| !(f.first as usize <= line && line <= f.last as usize));
        self.list.len() != before
    }

    /// The lines the folds open on.
    pub(super) fn opens(&self) -> impl Iterator<Item = u32> + '_ {
        self.list.iter().map(|f| f.open)
    }

    /// Opens the folds inside `first..=last` (and one that holds it exactly).
    pub(super) fn remove_within(&mut self, open: u32, last: u32) {
        self.list.retain(|f| !(open <= f.open && f.last <= last));
    }

    pub(super) fn clear(&mut self) {
        self.list.clear();
    }

    /// The folds follow an edit that started after line `at` and changed the number of lines by
    /// `delta`: those below move, those whose lines were cut away or that were edited at their
    /// opening line are opened.
    pub(super) fn edited(&mut self, at: usize, delta: i64) {
        let mv = |x: u32| (x as i64 + delta).max(0) as u32;
        let cut_to = at as i64 + (-delta).max(0);
        self.list = self
            .list
            .iter()
            .filter_map(|f| {
                let (open, last) = (f.open as usize, f.last as usize);
                if delta > 0 {
                    return match open.cmp(&at) {
                        std::cmp::Ordering::Less => Some(*f),
                        std::cmp::Ordering::Equal => None,
                        std::cmp::Ordering::Greater => Some(FoldRange { open: mv(f.open), first: mv(f.first), last: mv(f.last) }),
                    };
                }
                if last <= at {
                    Some(*f)
                } else if open as i64 > cut_to {
                    Some(FoldRange { open: mv(f.open), first: mv(f.first), last: mv(f.last) })
                } else {
                    None
                }
            })
            .collect();
    }

    /// Keeps the folds that are still blocks of the file.
    pub(super) fn retain_valid(&mut self, scopes: &Scopes) {
        self.list.retain(|f| scopes.fold_at(f.open as usize) == Some(*f));
    }

    /// The byte ranges of `text` the folds hide: from the start of their first line to the start
    /// of the line after their last.
    pub(super) fn byte_ranges(&self, text: &str) -> Vec<(usize, usize)> {
        if self.list.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.list.len());
        let mut folds = self.list.iter().peekable();
        let mut start = None;
        let mut at = 0usize;
        for (n, line) in text.split('\n').enumerate() {
            let Some(f) = folds.peek() else { break };
            if n == f.first as usize {
                start = Some(at);
            }
            if n == f.last as usize + 1 {
                out.push((start.take().unwrap_or(at), at));
                folds.next();
                if let Some(next) = folds.peek() {
                    if n == next.first as usize {
                        start = Some(at);
                    }
                }
            }
            at += line.len() + 1;
        }
        if let Some(s) = start {
            out.push((s, text.len()));
        }
        out
    }
}

/// A fingerprint of the text of a line without its indentation (FNV-1a: it must stay the same from
/// one run to the next, as it is saved).
pub(super) fn line_key(line: &str) -> u64 {
    line.trim().bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// The text of line `line` (from 0) without its `\n`; empty past the end.
pub(super) fn line_text(text: &str, line: usize) -> &str {
    text.split('\n').nth(line).unwrap_or("")
}

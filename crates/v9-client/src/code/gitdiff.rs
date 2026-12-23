//! The lines of a file that differ from the version git has (what the margin bars and the ruler show):
//! added, modified, and the place where lines were deleted. Plain text work; nothing here knows
//! the window.

/// What happened to a run of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Added,
    Modified,
    /// Lines of the old version are gone here: the mark is on the boundary above line `start`.
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    pub kind: Change,
    /// The first line (from 0) of the new text, and how many lines (0 for a deletion).
    pub start: u32,
    pub len: u32,
}

/// Above this many cells the middle of the two texts is one modified block instead of a line by line comparison.
const MAX_CELLS: usize = 1_500_000;

fn lines(text: &str) -> Vec<&str> {
    // a Windows line end is no difference
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// The differences of `text` from `base`, in order.
pub(super) fn diff(base: &str, text: &str) -> Vec<Mark> {
    if base == text {
        return Vec::new();
    }
    let (a, b) = (lines(base), lines(text));
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let mut out = Vec::new();
    let mut hunk = |removed: usize, added: usize, at: usize| {
        let start = (prefix + at) as u32;
        match (removed, added) {
            (0, 0) => {}
            (0, n) => out.push(Mark { kind: Change::Added, start, len: n as u32 }),
            (_, 0) => out.push(Mark { kind: Change::Deleted, start, len: 0 }),
            (_, n) => out.push(Mark { kind: Change::Modified, start, len: n as u32 }),
        }
    };
    if a.len() * b.len() > MAX_CELLS {
        hunk(a.len(), b.len(), 0);
        return out;
    }
    // the longest common subsequence of what is left, read from the end of both
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if a[i] == b[j] { lcs[at(i + 1, j + 1)] + 1 } else { lcs[at(i + 1, j)].max(lcs[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let (mut removed, mut added, mut from) = (0, 0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            hunk(removed, added, from);
            (removed, added) = (0, 0);
            i += 1;
            j += 1;
            from = j;
        } else if j == m || (i < n && lcs[at(i + 1, j)] >= lcs[at(i, j + 1)]) {
            removed += 1;
            i += 1;
        } else {
            added += 1;
            j += 1;
        }
    }
    hunk(removed, added, from);
    out
}

/// What the line `line` is marked as, if it is: a changed line, not a deletion.
#[cfg(test)]
pub(super) fn kind_at(marks: &[Mark], line: u32) -> Option<Change> {
    marks.iter().find(|m| m.kind != Change::Deleted && m.start <= line && line < m.start + m.len).map(|m| m.kind)
}

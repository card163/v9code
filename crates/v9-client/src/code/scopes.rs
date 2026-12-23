//! The block structure of a file: the scopes that sticky scroll pins at the top, and the
//! indentation the guides are drawn from. Plain text analysis; nothing here knows the window.

use super::*;

const NONE: u32 = u32::MAX;
/// A tab counts as this many columns, as the editor lays it out.
const TAB: u16 = 4;
/// Sticky scroll pins at most this many lines (VS Code's default).
pub(super) const MAX_STICKY: usize = 5;

/// A block of lines: `fn f() { … }`, `if (…) { … }`, an array, an indented Python body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Scope {
    /// The line that names the block (`fn f()`, `if (…)`): what gets pinned.
    pub header: u32,
    /// The line of the opening bracket.
    pub open: u32,
    /// The last line of the block (the closing bracket). Not after `header` when the block is
    /// not closed or fits on one line, so that it never applies.
    pub end: u32,
    parent: u32,
    /// A `#region` comment and its `#endregion`: pinned and listed like a block, folded as a region.
    pub marker: bool,
}

impl Scope {
    /// Whether the block is pinned while `line` is at the top: its header is above and the
    /// block has not ended.
    fn holds(&self, line: usize) -> bool {
        (self.header as usize) < line && line <= self.end as usize
    }
}

/// The blocks of a file, in the order they open.
#[derive(Debug, Default, Clone)]
pub(super) struct Scopes {
    list: Vec<Scope>,
    /// The blocks come from indentation: folding hides their last line too, since no closing
    /// bracket line is left to show.
    indent: bool,
    /// Runs of import lines (`use` / `import` / `#include` …) and `#region` comments that fold as one, by their first line.
    regions: Vec<FoldRange>,
    /// The `#region` comments by their first line, with the name after the word.
    marks: Vec<(FoldRange, String)>,
    /// The block comments of several lines.
    comments: Vec<FoldRange>,
}

/// The lines a block hides when it is folded: `first..=last`, under the line `open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FoldRange {
    pub open: u32,
    pub first: u32,
    pub last: u32,
}

impl Scopes {
    pub(super) fn compute(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Scopes {
        let mut scopes = match lang {
            Lang::Rust | Lang::Script | Lang::CLike | Lang::Java | Lang::Php | Lang::Json | Lang::Web => by_brackets(text, runs),
            Lang::Python | Lang::Yaml => by_indent(text),
            _ => Scopes::default(),
        };
        scopes.regions = import_regions(text, lang, runs);
        scopes.marks = marker_regions(text, lang, runs);
        scopes.comments = comment_folds(text, lang, runs);
        scopes.regions.extend(scopes.marks.iter().map(|m| m.0));
        scopes.regions.extend(scopes.comments.iter().copied());
        scopes.regions.sort_by_key(|r| (r.open, std::cmp::Reverse(r.last)));
        scopes.regions.dedup_by_key(|r| r.open);
        scopes.list = with_marker_scopes(std::mem::take(&mut scopes.list), &scopes.marks);
        scopes
    }

    /// The blocks that hold `line`, outermost first. Blocks that share a header line count once.
    pub(super) fn chain(&self, line: usize) -> Vec<Scope> {
        // the block that opened last is inside every block that holds the line, or is one
        let mut at = self.list.partition_point(|s| s.open as usize <= line).checked_sub(1);
        let mut out = Vec::new();
        while let Some(i) = at {
            let s = self.list[i];
            if s.holds(line) {
                out.push(s);
            }
            at = (s.parent != NONE).then_some(s.parent as usize);
        }
        out.reverse();
        out.dedup_by_key(|s| s.header); // the outer of two blocks on one header line stays
        out
    }

    /// The `#region` comments: their fold and the name after the word.
    pub(super) fn marks(&self) -> &[(FoldRange, String)] {
        &self.marks
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty() && self.regions.is_empty()
    }

    /// Every block as (its header line, its last line, the block it is in).
    pub(super) fn blocks(&self) -> impl Iterator<Item = (usize, usize, Option<usize>)> + '_ {
        self.list.iter().map(|s| (s.header as usize, s.end as usize, (s.parent != NONE).then_some(s.parent as usize)))
    }

    /// What folding the block hides: the lines under its opening line, up to the one before the
    /// closing bracket (for indentation blocks, to their last line). None when that is nothing.
    fn range_of(&self, s: &Scope) -> Option<FoldRange> {
        // a marker folds as the region it is (see `regions`)
        if s.marker {
            return None;
        }
        let first = s.open + 1;
        let last = if self.indent { s.end } else { s.end.checked_sub(1)? };
        (s.end > s.header && first <= last).then_some(FoldRange { open: s.open, first, last })
    }

    /// The fold that opens on `line`, if any (the outermost block that opens there).
    pub(super) fn fold_at(&self, line: usize) -> Option<FoldRange> {
        let from = self.list.partition_point(|s| (s.open as usize) < line);
        let block = self.list[from..].iter().take_while(|s| s.open as usize == line).find_map(|s| self.range_of(s));
        block.or_else(|| {
            let at = self.regions.partition_point(|r| (r.open as usize) < line);
            self.regions.get(at).filter(|r| r.open as usize == line).copied()
        })
    }

    /// The innermost block around `line` that can be folded and that `skip` does not refuse.
    pub(super) fn fold_around(&self, line: usize, skip: impl Fn(&FoldRange) -> bool) -> Option<FoldRange> {
        let mut block = None;
        let mut at = self.list.partition_point(|s| s.open as usize <= line).checked_sub(1);
        while let Some(i) = at {
            let s = &self.list[i];
            if line <= s.end as usize {
                if let Some(r) = self.range_of(s).filter(|r| !skip(r)) {
                    block = Some(r);
                    break;
                }
            }
            at = (s.parent != NONE).then_some(s.parent as usize);
        }
        // a run of imports around the line is a candidate too: the smaller of the two is the innermost
        let region = self.regions.iter().filter(|r| r.open as usize <= line && line <= r.last as usize && !skip(r)).min_by_key(|r| r.last - r.open).copied();
        match (block, region) {
            (Some(b), Some(r)) if r.last - r.open < b.last - b.open => Some(r),
            (Some(b), _) => Some(b),
            (None, r) => r,
        }
    }

    /// The folds `level` deep (1 is the outermost), for "fold level N".
    pub(super) fn folds_by_level(&self, level: usize) -> Vec<FoldRange> {
        let mut out = Vec::new();
        let mut enclosing: Vec<u32> = Vec::new();
        for r in self.all_folds() {
            while enclosing.last().is_some_and(|&last| last < r.open) {
                enclosing.pop();
            }
            if enclosing.len() + 1 == level {
                out.push(r);
            }
            enclosing.push(r.last);
        }
        out
    }

    /// The folds of the `#region` comments, and of the block comments.
    pub(super) fn mark_folds(&self) -> Vec<FoldRange> {
        self.marks.iter().map(|m| m.0).collect()
    }

    pub(super) fn comment_ranges(&self) -> &[FoldRange] {
        &self.comments
    }

    /// Every fold in the file, outermost first.
    pub(super) fn all_folds(&self) -> Vec<FoldRange> {
        let mut all: Vec<FoldRange> = self.list.iter().filter_map(|s| self.range_of(s)).chain(self.regions.iter().copied()).collect();
        all.sort_by_key(|r| (r.open, std::cmp::Reverse(r.last)));
        all
    }

    /// [`Scopes::sticky_by`] when every line is shown.
    #[cfg(test)]
    pub(super) fn sticky(&self, top: usize, max: usize) -> Vec<Scope> {
        self.sticky_by(top, max, |row| row)
    }

    /// The lines pinned when row `top` is the first one in view: row `i` of the pinned lines is
    /// the block that holds the line behind it, which is `line_of(top + i)` (folded lines take no
    /// row), since the rows above cover `i` lines.
    pub(super) fn sticky_by(&self, top: usize, max: usize, line_of: impl Fn(usize) -> usize) -> Vec<Scope> {
        let mut rows = Vec::new();
        for i in 0..max {
            match self.chain(line_of(top + i)).get(i) {
                Some(s) => rows.push(*s),
                None => break,
            }
        }
        rows
    }
}

/// Where the pinned rows sit, in pixels below the top of the view (`scroll_top` is how far the
/// text is scrolled). `ends` are the rows (not lines: folded ones take none) the blocks end on.
/// A row stays at its slot until the end of its block comes up behind it; then the block's last
/// line pushes it, and the rows it holds, out at the top.
pub(super) fn sticky_tops(ends: &[usize], scroll_top: f32, line_h: f32) -> Vec<f32> {
    let n = ends.len();
    ends.iter()
        .enumerate()
        .map(|(i, &end)| {
            let slot = i as f32 * line_h;
            let pushed = (end as f32 + 1.0) * line_h - scroll_top - (n - i) as f32 * line_h;
            slot.min(pushed)
        })
        .collect()
}

/// Blocks closed by brackets: `{` and `[` that open on one line and close on a later one.
fn by_brackets(text: &str, runs: &[(usize, usize, Kind)]) -> Scopes {
    let b = text.as_bytes();
    let mut starts = vec![0usize];
    starts.extend(b.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i + 1));
    let mut list: Vec<Scope> = Vec::new();
    let mut stack: Vec<(usize, u8)> = Vec::new(); // (scope, the bracket that closes it)
    // the block that closed last and the line it closed on: `} else {` closes one and opens the next
    let mut closed: Option<(usize, usize)> = None;
    let (mut run, mut line) = (0, 0);
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            line += 1;
            continue;
        }
        if !matches!(c, b'{' | b'[' | b'}' | b']') {
            continue;
        }
        while run < runs.len() && runs[run].1 <= i {
            run += 1;
        }
        if run < runs.len() && runs[run].0 <= i {
            continue; // in a string or a comment
        }
        if c == b'{' || c == b'[' {
            let floor = stack.last().map_or(0, |&(k, _)| list[k].open as usize);
            let header = header_line(text, &starts, runs, (line, i), floor);
            let parent = stack.last().map_or(NONE, |&(k, _)| k as u32);
            // a block that opens on the line another of its level closed on follows it, so that
            // the closed one, which still holds that line, is found from the new one
            let parent = match closed {
                Some((k, l)) if l == line && list[k].parent == parent => k as u32,
                _ => parent,
            };
            list.push(Scope { header: header as u32, open: line as u32, end: header as u32, parent, marker: false });
            stack.push((list.len() - 1, if c == b'{' { b'}' } else { b']' }));
        } else if let Some(&(k, want)) = stack.last() {
            if want == c {
                if line > list[k].open as usize {
                    list[k].end = line as u32;
                }
                closed = Some((k, line));
                stack.pop();
            }
        }
    }
    Scopes { list, indent: false, regions: Vec::new(), marks: Vec::new(), comments: Vec::new() }
}

/// Whether a (trimmed) line starts an import in `lang`: `use`, `import`, `from … import`, `#include` …
fn is_import(t: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => ["use ", "pub use ", "pub(crate) use ", "pub(super) use ", "extern crate "].iter().any(|k| t.starts_with(k)),
        Lang::Script | Lang::Java => t.starts_with("import ") || t.starts_with("import{"),
        Lang::Python => t.starts_with("import ") || (t.starts_with("from ") && t.contains(" import ")),
        Lang::Php => {
            // `use (` follows the parameters of a closure; the rest are includes and `use Foo\Bar;`
            (t.starts_with("use ") && !t.starts_with("use (")) || ["require ", "require_once ", "include ", "include_once ", "require_once(", "include_once("].iter().any(|k| t.starts_with(k))
        }
        Lang::CLike => {
            t.starts_with("import ") || t.starts_with("#include")
                || (t.starts_with("using ") && t.ends_with(';') && !t.starts_with("using (") && !t.starts_with("using var ") && !t.contains('='))
        }
        _ => false,
    }
}

/// Runs of at least two imports, with only blanks and comments between them, as folds that leave
/// the first import showing. An import that spans several lines (`use a::{ … };`) counts as one;
/// a run does not start with one, as that line already folds as a block.
fn import_regions(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Vec<FoldRange> {
    let mut out = Vec::new();
    if !matches!(lang, Lang::Rust | Lang::Script | Lang::CLike | Lang::Java | Lang::Php | Lang::Python) {
        return out;
    }
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for l in text.split('\n') {
        lines.push((at, l));
        at += l.len() + 1;
    }
    let depth = |l: &str| l.bytes().fold(0i32, |d, c| d + matches!(c, b'(' | b'[' | b'{') as i32 - matches!(c, b')' | b']' | b'}') as i32);
    // the import that starts on line `n` (not in a comment or a string), and the line it ends on
    let import_at = |n: usize| -> Option<usize> {
        let (start, l) = lines[n];
        let t = l.trim_start();
        if !is_import(t, lang) || in_text(runs, start + (l.len() - t.len())) {
            return None;
        }
        let (mut end, mut d) = (n, depth(t));
        while d > 0 && end + 1 < lines.len() {
            end += 1;
            d += depth(lines[end].1);
        }
        Some(end)
    };
    let comment = |t: &str| lang.line_comments().iter().any(|c| t.starts_with(c)) && !t.starts_with("#[") || t.starts_with("/*") || t.starts_with('*');
    let mut i = 0;
    while i < lines.len() {
        if import_at(i).is_none() {
            i += 1;
            continue;
        }
        let mut stmts: Vec<(usize, usize)> = Vec::new();
        let mut j = i;
        while j < lines.len() {
            let t = lines[j].1.trim();
            if let Some(end) = import_at(j) {
                stmts.push((j, end));
                j = end + 1;
            } else if t.is_empty() || comment(t) {
                j += 1;
            } else {
                break;
            }
        }
        while stmts.first().is_some_and(|s| s.1 > s.0) {
            stmts.remove(0);
        }
        if let (Some(first), Some(last)) = (stmts.first(), stmts.last()) {
            if stmts.len() >= 2 {
                out.push(FoldRange { open: first.0 as u32, first: first.0 as u32 + 1, last: last.1 as u32 });
            }
        }
        i = j.max(i + 1);
    }
    out
}

/// Whether `pos` is in a comment or a string.
fn in_text(runs: &[(usize, usize, Kind)], pos: usize) -> bool {
    runs.get(runs.partition_point(|r| r.1 <= pos)).is_some_and(|r| r.0 <= pos && matches!(r.2, Kind::Comment | Kind::Str | Kind::Regex))
}

/// Whether the line comment marking a region starts at `pos`: a comment that begins right there, or
/// a preprocessor line (`#region`) that is no comment at all; never a line inside a string or a block comment.
fn marker_at(runs: &[(usize, usize, Kind)], pos: usize) -> bool {
    match runs.get(runs.partition_point(|r| r.1 <= pos)).filter(|r| r.0 <= pos) {
        None => true,
        Some(r) => r.2 == Kind::Comment && r.0 == pos,
    }
}

/// How a line marks a region: `// #region`, `#region`, `# region x`, `// region: x`, `#pragma region`,
/// `// <editor-fold>`; and the matching `endregion` and `</editor-fold>`. `Some(true)` opens one.
fn region_marker(t: &str) -> Option<bool> {
    let body = if let Some(r) = t.strip_prefix("#pragma ") {
        r
    } else if let Some(r) = t.strip_prefix("//") {
        r
    } else {
        t.strip_prefix('#')?
    };
    let body = body.trim_start();
    let body = body.strip_prefix('#').map_or(body, str::trim_start);
    let word = |w: &str| body.strip_prefix(w).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
    if word("endregion") || body.starts_with("</editor-fold") {
        Some(false)
    } else if word("region") || body.starts_with("<editor-fold") {
        Some(true)
    } else {
        None
    }
}

/// Folds from a `#region` comment to its `#endregion`, which stays out of sight with the lines between:
/// the first line shows. Regions nest; a start with no end and an end with no start are ignored.
fn marker_regions(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Vec<(FoldRange, String)> {
    let mut out = Vec::new();
    if !matches!(lang, Lang::Rust | Lang::Script | Lang::CLike | Lang::Java | Lang::Php | Lang::Python | Lang::Shell) || !text.contains("region") && !text.contains("editor-fold") {
        return out;
    }
    let mut stack: Vec<(u32, String)> = Vec::new();
    let mut at = 0;
    for (n, l) in text.split('\n').enumerate() {
        let t = l.trim_start();
        if let Some(open) = region_marker(t).filter(|_| marker_at(runs, at + (l.len() - t.len()))) {
            if open {
                stack.push((n as u32, region_name(t)));
            } else if let Some((start, name)) = stack.pop() {
                if n as u32 > start {
                    out.push((FoldRange { open: start, first: start + 1, last: n as u32 }, name));
                }
            }
        }
        at += l.len() + 1;
    }
    out.sort_by_key(|m| m.0.open);
    out
}

/// What is written after `#region`: its name.
fn region_name(t: &str) -> String {
    let body = t.strip_prefix("#pragma ").or_else(|| t.strip_prefix("//")).or_else(|| t.strip_prefix('#')).unwrap_or(t).trim_start();
    let body = body.strip_prefix('#').map_or(body, str::trim_start);
    let rest = body.strip_prefix("region").unwrap_or_else(|| body.strip_prefix("<editor-fold").unwrap_or(body));
    let rest = rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace()).trim_end_matches('>').trim();
    // `<editor-fold desc="x">`
    let rest = rest.strip_prefix("desc=").map_or(rest, |d| d.trim_matches('"'));
    if rest.is_empty() { "region".to_string() } else { rest.to_string() }
}

/// Block comments over several lines, to fold from the line they start on.
fn comment_folds(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Vec<FoldRange> {
    let Some((open, _)) = lang.block_comment() else { return Vec::new() };
    let starts: Vec<usize> = std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect();
    let line_of = |at: usize| starts.partition_point(|s| *s <= at) - 1;
    runs.iter()
        .filter(|r| r.2 == Kind::Comment && text[r.0..r.1].starts_with(open))
        .filter_map(|&(s, e, _)| {
            let (a, b) = (line_of(s), line_of(e.saturating_sub(1)));
            (b > a).then_some(FoldRange { open: a as u32, first: a as u32 + 1, last: b as u32 })
        })
        .collect()
}

/// The scopes with one for each `#region`, so that sticky scroll and the breadcrumbs see them: a
/// region sits in the innermost block around it, and takes in the blocks inside it.
fn with_marker_scopes(list: Vec<Scope>, marks: &[(FoldRange, String)]) -> Vec<Scope> {
    if marks.is_empty() {
        return list;
    }
    let n = list.len();
    let mut all = list;
    for (k, (r, _)) in marks.iter().enumerate() {
        let me = n + k;
        // the innermost scope that holds the region (blocks, and regions before this one)
        let parent = (0..me).filter(|&i| all[i].open < r.open && all[i].end > r.last).max_by_key(|&i| all[i].open).map_or(NONE, |p| p as u32);
        // what is inside it and had that parent goes into the region
        for item in all.iter_mut().take(me) {
            if item.parent == parent && item.open > r.open && item.end <= r.last {
                item.parent = me as u32;
            }
        }
        all.push(Scope { header: r.open, open: r.open, end: r.last, parent, marker: true });
    }
    // in the order they open, the parents renumbered
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|&i| (all[i].open, std::cmp::Reverse(all[i].end), i));
    let mut at = vec![0u32; all.len()];
    for (new, &old) in order.iter().enumerate() {
        at[old] = new as u32;
    }
    order
        .into_iter()
        .map(|i| {
            let mut s = all[i];
            if s.parent != NONE {
                s.parent = at[s.parent as usize];
            }
            s
        })
        .collect()
}

fn in_run(runs: &[(usize, usize, Kind)], pos: usize) -> bool {
    runs.get(runs.partition_point(|r| r.1 <= pos)).is_some_and(|r| r.0 <= pos)
}

/// The line a block is named by, for the bracket at `open = (line, byte)`. Usually its own line;
/// higher when that line closes more brackets than it opens (a condition over several lines), and
/// the line above when the bracket stands alone (`{` on its own line). Never above `floor`.
fn header_line(text: &str, starts: &[usize], runs: &[(usize, usize, Kind)], open: (usize, usize), floor: usize) -> usize {
    let b = text.as_bytes();
    let end_of = |l: usize| if l + 1 < starts.len() { starts[l + 1] - 1 } else { text.len() };
    let (mut line, mut upto) = open;
    for _ in 0..4 {
        let (mut depth, mut l, mut end) = (0i32, line, upto);
        let h = loop {
            for pos in (starts[l]..end).rev() {
                match b[pos] {
                    b')' | b']' if !in_run(runs, pos) => depth += 1,
                    b'(' | b'[' if !in_run(runs, pos) => depth -= 1,
                    _ => {}
                }
            }
            if depth <= 0 || l <= floor || line - l >= 20 {
                break l;
            }
            l -= 1;
            end = end_of(l);
        };
        let seen = if h == line { upto } else { end_of(h) };
        if h <= floor || !text[starts[h]..seen].trim().is_empty() {
            return h;
        }
        // the bracket stands alone: the name is on the nearest line above that has text
        let mut p = h;
        while p > floor {
            p -= 1;
            if !text[starts[p]..end_of(p)].trim().is_empty() {
                break;
            }
        }
        if text[starts[p]..end_of(p)].trim().is_empty() {
            return h;
        }
        (line, upto) = (p, end_of(p));
    }
    line
}

/// Blocks by indentation (Python, YAML): a line followed by deeper lines owns them.
fn by_indent(text: &str) -> Scopes {
    let mut list: Vec<Scope> = Vec::new();
    let mut stack: Vec<(usize, u16)> = Vec::new();
    let mut last = 0u32; // the last line that has text
    for (n, line) in text.split('\n').enumerate() {
        let Some(ind) = line_indent(line) else { continue };
        if line.trim_start().starts_with('#') {
            continue; // a comment at any indent does not end a block
        }
        while let Some(&(k, i)) = stack.last() {
            if i < ind {
                break;
            }
            list[k].end = last;
            stack.pop();
        }
        let parent = stack.last().map_or(NONE, |&(k, _)| k as u32);
        list.push(Scope { header: n as u32, open: n as u32, end: n as u32, parent, marker: false });
        stack.push((list.len() - 1, ind));
        last = n as u32;
    }
    for (k, _) in stack {
        list[k].end = last;
    }
    Scopes { list, indent: true, regions: Vec::new(), marks: Vec::new(), comments: Vec::new() }
}

/// The width of the leading white space of a line in columns; `None` for a line with no text.
fn line_indent(line: &str) -> Option<u16> {
    let mut cols = 0u16;
    for ch in line.chars() {
        match ch {
            ' ' => cols = cols.saturating_add(1),
            '\t' => cols = cols.saturating_add(TAB),
            c if c.is_whitespace() => {}
            _ => return Some(cols),
        }
    }
    None
}

/// How far each line is indented, and the indent step of the file.
#[derive(Debug, Clone)]
pub(super) struct Indents {
    /// Columns of one indent level.
    pub unit: u16,
    /// Per line; a line with no text takes the smaller of the lines around it, so that guides
    /// run on through blank lines.
    cols: Vec<u16>,
}

impl Default for Indents {
    fn default() -> Self {
        Indents { unit: 4, cols: Vec::new() }
    }
}

impl Indents {
    pub(super) fn compute(text: &str) -> Indents {
        let raw: Vec<Option<u16>> = text.split('\n').map(line_indent).collect();
        // the usual step between a line and the deeper one after it
        let mut steps = [0u32; 9];
        let mut prev = None;
        for &c in raw.iter().flatten() {
            if let Some(p) = prev.filter(|&p| c > p && c - p <= 8) {
                steps[(c - p) as usize] += 1;
            }
            prev = Some(c);
        }
        let unit = if steps.iter().sum::<u32>() == 0 { 4 } else { (2..=8usize).max_by_key(|&d| (steps[d], std::cmp::Reverse(d))).unwrap_or(4) as u16 };
        let mut next = vec![0u16; raw.len()];
        let mut after = 0;
        for (i, r) in raw.iter().enumerate().rev() {
            after = r.unwrap_or(after);
            next[i] = after;
        }
        let mut before = 0;
        let cols = raw
            .iter()
            .enumerate()
            .map(|(i, r)| match r {
                Some(c) => {
                    before = *c;
                    *c
                }
                None => before.min(next[i]),
            })
            .collect();
        Indents { unit, cols }
    }

    pub(super) fn len(&self) -> usize {
        self.cols.len()
    }

    pub(super) fn col(&self, line: usize) -> u16 {
        self.cols.get(line).copied().unwrap_or(0)
    }

    /// The guide to draw bright for a caret on `line`: its column and the first and last line
    /// it runs over. On a line that opens a block it is the guide of the block's body; on a
    /// line that closes one, the guide of the block above; else the guide just left of the text.
    pub(super) fn active(&self, line: usize) -> Option<(u16, usize, usize)> {
        let n = self.cols.len();
        if line >= n {
            return None;
        }
        let unit = self.unit.max(1);
        let w = self.cols[line];
        let (col, seed) = if self.cols.get(line + 1).is_some_and(|&x| x > w) {
            (w / unit * unit, line + 1)
        } else if line > 0 && self.cols[line - 1] > w {
            (w / unit * unit, line - 1)
        } else if w > 0 {
            ((w - 1) / unit * unit, line)
        } else {
            return None;
        };
        let inside = |l: usize| self.cols[l] > col;
        if !inside(seed) {
            return None;
        }
        let mut from = seed;
        while from > 0 && inside(from - 1) {
            from -= 1;
        }
        let mut to = seed;
        while to + 1 < n && inside(to + 1) {
            to += 1;
        }
        Some((col, from, to))
    }
}


#[cfg(test)]
impl Scopes {
    /// The runs of imports, as (open, first, last).
    pub(super) fn import_runs(&self) -> Vec<(u32, u32, u32)> {
        self.regions.iter().filter(|r| !self.comments.contains(r)).map(|r| (r.open, r.first, r.last)).collect()
    }
}

//! The editing logic behind code mode that needs no window: several carets editing together,
//! searching, replacing, and the file operations of the explorer. Positions are character
//! offsets, as in egui's text cursors.

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- carets

/// A selection: `anchor` is where it started, `head` is where the caret is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub fn at(i: usize) -> Sel {
        Sel { anchor: i, head: i }
    }
    pub fn range(self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }
}

pub enum Edit<'a> {
    Insert(&'a str),
    Backspace,
    Delete,
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(b, _)| b)
}

/// Applies one edit at every selection at once. `sels` is rewritten to the carets after the
/// edit, in text order, with overlapping ones merged; the returned index is where the selection
/// that was at `primary` ended up.
pub fn apply(text: &mut String, sels: &mut Vec<Sel>, primary: usize, edit: Edit) -> usize {
    let total = text.chars().count();
    // (start, end, replacement) per selection, remembering which one was the primary
    let mut spans: Vec<(usize, usize, bool)> = sels
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (lo, hi) = s.range();
            let (lo, hi) = match edit {
                Edit::Insert(_) => (lo, hi),
                Edit::Backspace if lo == hi => (lo.saturating_sub(1), hi),
                Edit::Delete if lo == hi => (lo, (hi + 1).min(total)),
                _ => (lo, hi),
            };
            (lo, hi, i == primary)
        })
        .collect();
    spans.sort_by_key(|s| (s.0, s.1));
    // overlapping edits collapse into the earlier one
    let mut kept: Vec<(usize, usize, bool)> = Vec::new();
    for s in spans {
        match kept.last_mut() {
            Some(last) if s.0 < last.1 || (s.0 == last.1 && s.0 == s.1 && last.0 == last.1) => last.2 |= s.2,
            _ => kept.push(s),
        }
    }
    let ins: &str = if let Edit::Insert(s) = edit { s } else { "" };
    let ins_len = ins.chars().count();
    // apply back to front so earlier offsets stay valid
    for &(lo, hi, _) in kept.iter().rev() {
        let (b0, b1) = (byte_of(text, lo), byte_of(text, hi));
        text.replace_range(b0..b1, ins);
    }
    let mut out = Vec::with_capacity(kept.len());
    let mut new_primary = 0;
    let mut shift: isize = 0;
    for (n, &(lo, hi, was_primary)) in kept.iter().enumerate() {
        let pos = (lo as isize + shift) as usize + ins_len;
        shift += ins_len as isize - (hi - lo) as isize;
        out.push(Sel::at(pos));
        if was_primary {
            new_primary = n;
        }
    }
    *sels = out;
    new_primary
}

/// The word around character `i`: `(start, end)`, empty when `i` is not in or next to a word.
pub fn word_at(text: &str, i: usize) -> (usize, usize) {
    let word = |c: &char| c.is_alphanumeric() || *c == '_';
    let byte = byte_of(text, i);
    let at = if byte == text.len() { text.chars().count() } else { i };
    let left = text[..byte].chars().rev().take_while(word).count();
    let right = text[byte..].chars().take_while(word).count();
    (at - left, at + right)
}

/// Sorts selections, drops duplicates and ones that overlap an earlier one; returns where the
/// selection that was at `primary` is now.
pub fn normalize(sels: &mut Vec<Sel>, primary: usize) -> usize {
    let target = sels.get(primary).copied();
    sels.sort_by_key(|s| s.range());
    let mut out: Vec<Sel> = Vec::new();
    for s in sels.drain(..) {
        if out.last().is_some_and(|l| s.range().0 < l.range().1 || (s.range() == l.range())) {
            continue;
        }
        out.push(s);
    }
    *sels = out;
    target.and_then(|t| sels.iter().position(|s| s.range() == t.range())).unwrap_or(0)
}

/// Cmd+D: with the last selection empty, selects the word under it; otherwise adds the next
/// occurrence of the selected text (wrapping around). False when nothing was added.
pub fn add_next_occurrence(text: &str, sels: &mut Vec<Sel>) -> bool {
    let Some(&last) = sels.last() else { return false };
    if last.is_empty() {
        let (s, e) = word_at(text, last.head);
        if s == e {
            return false;
        }
        *sels.last_mut().unwrap() = Sel { anchor: s, head: e };
        return true;
    }
    let (lo, hi) = last.range();
    let chars: Vec<char> = text.chars().collect();
    let needle = &chars[lo..hi];
    let n = needle.len();
    let at = |i: usize| i + n <= chars.len() && chars[i..i + n] == *needle;
    let taken = |i: usize| sels.iter().any(|s| s.range() == (i, i + n));
    for k in 1..=chars.len() {
        let i = (hi + k - 1) % chars.len().max(1);
        if at(i) && !taken(i) {
            sels.push(Sel { anchor: i, head: i + n });
            return true;
        }
    }
    false
}

/// Cmd+Shift+L: a selection on every occurrence of the selected text (or the word at the caret).
pub fn select_all_occurrences(text: &str, sels: &mut Vec<Sel>) -> bool {
    let Some(&first) = sels.first() else { return false };
    let (lo, hi) = if first.is_empty() { word_at(text, first.head) } else { first.range() };
    if lo == hi {
        return false;
    }
    let needle: String = text.chars().skip(lo).take(hi - lo).collect();
    let found = find_all(text, &needle, true);
    *sels = found.into_iter().map(|(s, e)| Sel { anchor: s, head: e }).collect();
    !sels.is_empty()
}

// ---------------------------------------------------------------- search

/// Most matches kept for one search.
pub const MAX_MATCHES: usize = 100_000;

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Every non-overlapping occurrence of `query` as `(start, end)` character offsets.
pub fn find_all(text: &str, query: &str, case: bool) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let norm = |c: char| if case { c } else { fold(c) };
    let hay: Vec<char> = text.chars().map(norm).collect();
    let pat: Vec<char> = query.chars().map(norm).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + pat.len() <= hay.len() && out.len() < MAX_MATCHES {
        if hay[i..i + pat.len()] == pat[..] {
            out.push((i, i + pat.len()));
            i += pat.len();
        } else {
            i += 1;
        }
    }
    out
}

/// The text with each match replaced.
pub fn replace_matches(text: &str, matches: &[(usize, usize)], with: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for &(s, e) in matches {
        if s < at || e > chars.len() {
            continue;
        }
        out.extend(&chars[at..s]);
        out.push_str(with);
        at = e;
    }
    out.extend(&chars[at..]);
    out
}

/// Index of the first match that starts at or after `from`, wrapping; `back` looks the other way.
pub fn step(matches: &[(usize, usize)], from: usize, back: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    if back {
        matches.iter().rposition(|m| m.0 < from).or(Some(matches.len() - 1))
    } else {
        matches.iter().position(|m| m.0 >= from).or(Some(0))
    }
}

// ---------------------------------------------------------------- files

/// A name for a new file or folder (or a rename): one path component, not empty.
pub fn check_name(name: &str) -> Result<&str, &'static str> {
    let n = name.trim();
    if n.is_empty() {
        Err("Enter a name")
    } else if n == "." || n == ".." || n.contains('/') || n.contains('\\') || n.contains('\0') {
        Err("A name cannot contain slashes")
    } else {
        Ok(n)
    }
}

fn target_in(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let n = check_name(name).map_err(|e| e.to_string())?;
    let p = dir.join(n);
    if p.exists() {
        return Err(format!("{n} already exists"));
    }
    Ok(p)
}

pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = target_in(dir, name)?;
    std::fs::write(&p, "").map_err(|e| e.to_string())?;
    Ok(p)
}

pub fn create_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = target_in(dir, name)?;
    std::fs::create_dir(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = path.parent().ok_or("no parent folder")?;
    let n = check_name(name).map_err(|e| e.to_string())?;
    if path.file_name().is_some_and(|f| f == n) {
        return Ok(path.to_path_buf());
    }
    let p = target_in(dir, n)?;
    std::fs::rename(path, &p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// Deletes a file, or a folder with everything in it. Permanent.
pub fn delete(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, sels: &[(usize, usize)], edit: Edit) -> (String, Vec<(usize, usize)>) {
        let mut t = text.to_string();
        let mut s: Vec<Sel> = sels.iter().map(|&(a, h)| Sel { anchor: a, head: h }).collect();
        apply(&mut t, &mut s, 0, edit);
        (t, s.iter().map(|s| s.range()).collect())
    }

    #[test]
    fn typing_goes_to_every_caret_and_carets_follow() {
        let (t, s) = run("a\nb\nc", &[(1, 1), (3, 3), (5, 5)], Edit::Insert("X"));
        assert_eq!(t, "aX\nbX\ncX");
        assert_eq!(s, vec![(2, 2), (5, 5), (8, 8)]);
    }

    #[test]
    fn typing_over_selections_replaces_them() {
        let (t, s) = run("foo bar foo", &[(0, 3), (8, 11)], Edit::Insert("quux"));
        assert_eq!(t, "quux bar quux");
        assert_eq!(s, vec![(4, 4), (13, 13)]);
    }

    #[test]
    fn backspace_and_delete_at_every_caret() {
        let (t, s) = run("ab\ncd", &[(2, 2), (5, 5)], Edit::Backspace);
        assert_eq!((t.as_str(), s), ("a\nc", vec![(1, 1), (3, 3)]));
        let (t, _) = run("ab\ncd", &[(0, 0), (3, 3)], Edit::Delete);
        assert_eq!(t, "b\nd");
        // at the very start / end there is nothing to remove
        let (t, _) = run("ab", &[(0, 0)], Edit::Backspace);
        assert_eq!(t, "ab");
        let (t, _) = run("ab", &[(2, 2)], Edit::Delete);
        assert_eq!(t, "ab");
    }

    #[test]
    fn backspace_joins_lines_and_works_with_non_ascii() {
        let (t, _) = run("你好\n世界", &[(3, 3), (5, 5)], Edit::Backspace);
        assert_eq!(t, "你好世");
    }

    #[test]
    fn touching_carets_do_not_eat_the_same_character_twice() {
        let (t, s) = run("abc", &[(2, 2), (2, 2)], Edit::Backspace);
        assert_eq!(t, "ac");
        assert_eq!(s.len(), 1);
        let (t, _) = run("abcd", &[(2, 2), (3, 3)], Edit::Backspace);
        assert_eq!(t, "ad");
    }

    #[test]
    fn the_primary_caret_is_tracked() {
        let mut t = "a\nb".to_string();
        let mut s = vec![Sel::at(3), Sel::at(1)]; // primary is the one at 3
        let p = apply(&mut t, &mut s, 0, Edit::Insert("-"));
        assert_eq!(t, "a-\nb-");
        assert_eq!(s[p].head, 5);
    }

    #[test]
    fn words_and_next_occurrence() {
        assert_eq!(word_at("let foo_bar = 1", 6), (4, 11));
        assert_eq!(word_at("a  b", 2), (2, 2));
        let text = "foo bar foo baz foo";
        let mut s = vec![Sel::at(1)];
        assert!(add_next_occurrence(text, &mut s));
        assert_eq!(s, vec![Sel { anchor: 0, head: 3 }]);
        assert!(add_next_occurrence(text, &mut s));
        assert!(add_next_occurrence(text, &mut s));
        assert_eq!(s.iter().map(|s| s.range()).collect::<Vec<_>>(), vec![(0, 3), (8, 11), (16, 19)]);
        // all taken: nothing more to add
        assert!(!add_next_occurrence(text, &mut s));
        // wraps past the end
        let mut s = vec![Sel { anchor: 16, head: 19 }];
        assert!(add_next_occurrence(text, &mut s));
        assert_eq!(s.last().unwrap().range(), (0, 3));
    }

    #[test]
    fn select_every_occurrence() {
        let mut s = vec![Sel::at(9)];
        assert!(select_all_occurrences("foo bar foo", &mut s));
        assert_eq!(s.iter().map(|s| s.range()).collect::<Vec<_>>(), vec![(0, 3), (8, 11)]);
        let mut s = vec![Sel::at(3)];
        assert!(!select_all_occurrences("foo bar", &mut s) || s.len() == 1);
        let mut s = vec![Sel::at(2)];
        assert!(!select_all_occurrences("a  b", &mut s));
    }

    #[test]
    fn normalizing_sorts_and_merges() {
        let mut s = vec![Sel::at(5), Sel { anchor: 1, head: 4 }, Sel::at(5), Sel::at(2)];
        let p = normalize(&mut s, 0);
        assert_eq!(s.iter().map(|s| s.range()).collect::<Vec<_>>(), vec![(1, 4), (5, 5)]);
        assert_eq!(s[p].range(), (5, 5));
    }

    #[test]
    fn find_ignores_case_unless_told_and_counts_characters() {
        assert_eq!(find_all("Foo foo FOO", "foo", false), vec![(0, 3), (4, 7), (8, 11)]);
        assert_eq!(find_all("Foo foo FOO", "foo", true), vec![(4, 7)]);
        assert_eq!(find_all("你好 你好", "你好", true), vec![(0, 2), (3, 5)]);
        assert!(find_all("abc", "", true).is_empty());
        assert_eq!(find_all("aaaa", "aa", true), vec![(0, 2), (2, 4)]);
    }

    #[test]
    fn replace_and_stepping() {
        let m = find_all("a-b-c", "-", true);
        assert_eq!(replace_matches("a-b-c", &m, "::"), "a::b::c");
        assert_eq!(replace_matches("你-好", &find_all("你-好", "-", true), ""), "你好");
        let m = vec![(2, 3), (6, 7), (9, 10)];
        assert_eq!(step(&m, 0, false), Some(0));
        assert_eq!(step(&m, 3, false), Some(1));
        assert_eq!(step(&m, 10, false), Some(0), "wraps forward");
        assert_eq!(step(&m, 6, true), Some(0));
        assert_eq!(step(&m, 2, true), Some(2), "wraps backward");
        assert_eq!(step(&[], 0, false), None);
    }

    #[test]
    fn names_are_one_path_component() {
        assert_eq!(check_name("  a.rs "), Ok("a.rs"));
        assert!(check_name("").is_err() && check_name("  ").is_err());
        assert!(check_name("a/b").is_err() && check_name("..").is_err() && check_name("a\\b").is_err());
    }

    #[test]
    fn create_rename_delete_on_disk() {
        let d = std::env::temp_dir().join(format!("v9-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = create_file(&d, "a.txt").unwrap();
        assert!(f.is_file());
        assert!(create_file(&d, "a.txt").unwrap_err().contains("already exists"));
        assert!(create_file(&d, "../x").is_err());
        let sub = create_dir(&d, "sub").unwrap();
        std::fs::write(sub.join("in.txt"), "x").unwrap();
        let moved = rename(&f, "b.txt").unwrap();
        assert!(moved.is_file() && !f.exists());
        assert!(rename(&moved, "sub").unwrap_err().contains("already exists"), "never overwrites");
        assert_eq!(rename(&moved, "b.txt").unwrap(), moved);
        delete(&moved).unwrap();
        assert!(!moved.exists());
        delete(&sub).unwrap();
        assert!(!sub.exists());
        assert!(delete(&sub).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}

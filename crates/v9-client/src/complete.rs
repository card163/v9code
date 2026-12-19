//! Code completion, after VS Code's suggest widget: candidates are the language's keywords and the
//! words found in the open files ("word based suggestions"), filtered by a fuzzy match on the
//! word before the caret and ranked by match quality, then by how near the word sits to the
//! caret (keywords last), then by name.

use crate::edit::word_at;

/// What a candidate is, shown at the right of its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Word,
}

/// A thing that could be inserted; `dist` is how far (in characters) its nearest use in the
/// current file is from the caret.
#[derive(Debug, Clone, PartialEq)]
pub struct Cand {
    pub label: String,
    pub kind: Kind,
    pub dist: usize,
}

/// A candidate that matched what was typed: the characters of `label` that matched are in `marks`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub kind: Kind,
    pub marks: Vec<usize>,
    score: i32,
    dist: usize,
}

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Longest candidate worth matching; longer "words" are data blobs, not names.
const MAX_WORD: usize = 64;
const MIN_WORD: usize = 3;
pub const MAX_ITEMS: usize = 60;

fn boundary(w: &[char], j: usize) -> bool {
    j == 0 || matches!(w[j - 1], '_' | '-' | '$') || (w[j - 1].is_lowercase() && w[j].is_uppercase()) || (!w[j - 1].is_alphabetic() && w[j].is_alphabetic())
}

/// A fuzzy match of `pattern` in `word`, VS Code style: the pattern's characters appear in
/// order, the first one at the start of the word or of a part of it (`_`, camelCase); matches at
/// word starts, in a row and in the same case score higher. Returns the score and the matched
/// character positions.
pub fn fuzzy(pattern: &str, word: &str) -> Option<(i32, Vec<usize>)> {
    let p: Vec<char> = pattern.chars().collect();
    let w: Vec<char> = word.chars().collect();
    if p.is_empty() {
        return Some((0, Vec::new()));
    }
    if p.len() > w.len() || w.len() > MAX_WORD {
        return None;
    }
    let eq = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    // cheap rejection: is it a subsequence at all?
    let mut at = 0;
    for &c in &w {
        if at < p.len() && eq(p[at], c) {
            at += 1;
        }
    }
    if at < p.len() {
        return None;
    }
    const NO: i32 = i32::MIN / 2;
    let (n, m) = (p.len(), w.len());
    // best[i][j]: best score with pattern[i] matched at word[j]; from[i][j]: where pattern[i-1] was
    let mut best = vec![vec![NO; m]; n];
    let mut from = vec![vec![usize::MAX; m]; n];
    for i in 0..n {
        for j in i..m {
            if !eq(p[i], w[j]) {
                continue;
            }
            let mut here = 1 + if p[i] == w[j] { 1 } else { 0 };
            if boundary(&w, j) {
                here += 6;
            }
            if i == 0 {
                if !boundary(&w, j) {
                    continue;
                }
                if j == 0 {
                    here += 8;
                }
                best[0][j] = here - j.min(6) as i32;
            } else {
                let mut top = NO;
                let mut arg = usize::MAX;
                for (k, &before) in best[i - 1].iter().enumerate().take(j).skip(i - 1) {
                    if before == NO {
                        continue;
                    }
                    let s = before + if k + 1 == j { 5 } else { -((j - k - 1).min(4) as i32) };
                    if s > top {
                        top = s;
                        arg = k;
                    }
                }
                if top > NO {
                    best[i][j] = top + here;
                    from[i][j] = arg;
                }
            }
        }
    }
    let (mut j, mut score) = (usize::MAX, NO);
    for (k, &s) in best[n - 1].iter().enumerate() {
        if s > score {
            score = s;
            j = k;
        }
    }
    if j == usize::MAX {
        return None;
    }
    let mut marks = vec![0; n];
    for i in (0..n).rev() {
        marks[i] = j;
        j = from[i][j];
    }
    // a shorter name wins a tie, as a whole-word match beats a long one that merely contains it
    Some((score * 4 - (w.len() - n) as i32 / 4, marks))
}

/// The words of `text`: names of at least three characters, not numbers.
fn words_of(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start = 0;
    for (i, c) in text.chars().chain(std::iter::once(' ')).enumerate() {
        if is_word_char(c) {
            if cur.is_empty() {
                start = i;
            }
            cur.push(c);
        } else if !cur.is_empty() {
            if cur.chars().count() >= MIN_WORD && !cur.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                out.push((start, std::mem::take(&mut cur)));
            } else {
                cur.clear();
            }
        }
    }
    out
}

/// The candidates for a caret at `caret` (a character offset) in `text`: the keywords, the words
/// of this file (except the one being typed) and the words of the `others` (other open files).
pub fn candidates(text: &str, caret: usize, keywords: &[&str], others: &[&str]) -> Vec<Cand> {
    let (cs, ce) = word_at(text, caret);
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (pos, w) in words_of(text) {
        let len = w.chars().count();
        if pos == cs && pos + len == ce {
            continue; // what is being typed is not a suggestion for itself
        }
        let d = if caret < pos { pos - caret } else { caret.saturating_sub(pos + len) };
        let e = seen.entry(w).or_insert(d);
        *e = (*e).min(d);
    }
    for t in others {
        for (_, w) in words_of(t) {
            seen.entry(w).or_insert(usize::MAX / 2);
        }
    }
    let mut out: Vec<Cand> = keywords.iter().map(|k| Cand { label: k.to_string(), kind: Kind::Keyword, dist: usize::MAX }).collect();
    for (label, dist) in seen {
        if !keywords.contains(&label.as_str()) {
            out.push(Cand { label, kind: Kind::Word, dist });
        }
    }
    out
}

/// Filters and ranks candidates against what was typed before the caret.
pub fn rank(cands: &[Cand], prefix: &str) -> Vec<Item> {
    let mut out: Vec<Item> = cands
        .iter()
        .filter(|c| c.label != prefix)
        .filter_map(|c| {
            let (score, marks) = fuzzy(prefix, &c.label)?;
            Some(Item { label: c.label.clone(), kind: c.kind, marks, score, dist: c.dist })
        })
        .collect();
    out.sort_by(|a, b| b.score.cmp(&a.score).then(a.dist.cmp(&b.dist)).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())).then_with(|| a.label.cmp(&b.label)));
    out.truncate(MAX_ITEMS);
    out
}

/// The open suggestion list.
pub struct Suggest {
    /// Where the word being completed starts (character offset).
    pub start: usize,
    pub cands: Vec<Cand>,
    pub items: Vec<Item>,
    pub sel: usize,
    /// The text length and caret the list was last filtered for.
    pub key: (usize, usize),
    /// Where each visible row was drawn last frame, for mouse picks.
    pub rows: Vec<(usize, eframe::egui::Rect)>,
}

impl Suggest {
    pub fn open(text: &str, caret: usize, keywords: &[&str], others: &[&str], force: bool) -> Option<Suggest> {
        let (s, e) = word_at(text, caret);
        let before = e.min(caret);
        if !force && (s >= caret || caret != e) {
            return None;
        }
        let prefix: String = text.chars().skip(s).take(before.saturating_sub(s)).collect();
        if !force && (prefix.is_empty() || prefix.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        let start = if s <= caret { s } else { caret };
        let cands = candidates(text, caret, keywords, others);
        let items = rank(&cands, &prefix);
        if items.is_empty() {
            return None;
        }
        Some(Suggest { start, cands, items, sel: 0, key: (text.len(), caret), rows: Vec::new() })
    }

    /// Filters again for the text as it is now; false when nothing is left to suggest.
    pub fn update(&mut self, text: &str, caret: usize) -> bool {
        if self.key == (text.len(), caret) {
            return true;
        }
        let (s, _) = word_at(text, caret);
        if caret < self.start || (s != self.start && !(s == caret && caret == self.start)) {
            return false;
        }
        let prefix: String = text.chars().skip(self.start).take(caret - self.start).collect();
        let items = rank(&self.cands, &prefix);
        if items.is_empty() {
            return false;
        }
        self.sel = items.iter().position(|i| self.items.get(self.sel).is_some_and(|o| o.label == i.label)).unwrap_or(0);
        self.items = items;
        self.key = (text.len(), caret);
        true
    }

    pub fn step(&mut self, down: bool) {
        let n = self.items.len();
        self.sel = if down { (self.sel + 1) % n } else { (self.sel + n - 1) % n };
    }
}

/// Replaces the characters `start..caret` of `text` with `label`; returns the new caret.
pub fn accept(text: &mut String, start: usize, caret: usize, label: &str) -> usize {
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(b, _)| b);
    let (b0, b1) = (byte(start), byte(caret));
    text.replace_range(b0..b1, label);
    start + label.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.label.as_str()).collect()
    }

    #[test]
    fn fuzzy_needs_the_first_letter_at_a_word_start_and_the_rest_in_order() {
        assert!(fuzzy("fn", "function").is_some());
        assert!(fuzzy("gc", "getCount").is_some());
        assert!(fuzzy("gc", "get_count").is_some());
        assert!(fuzzy("ount", "getCount").is_none()); // first letter mid-word
        assert!(fuzzy("xy", "function").is_none());
        assert!(fuzzy("nf", "function").is_none()); // wrong order
        assert_eq!(fuzzy("gc", "getCount").unwrap().1, vec![0, 3]);
    }

    #[test]
    fn prefixes_and_camel_case_outrank_scattered_matches() {
        let (prefix, _) = fuzzy("con", "const").unwrap();
        let (camel, _) = fuzzy("con", "createOldNode").unwrap();
        assert!(prefix > camel);
        let (exact_case, _) = fuzzy("Get", "GetName").unwrap();
        let (other_case, _) = fuzzy("Get", "getName").unwrap();
        assert!(exact_case > other_case);
    }

    #[test]
    fn words_come_from_the_file_but_not_the_one_being_typed() {
        let text = "let counter = 1;\nlet count_all = counter + co";
        let caret = text.chars().count();
        let cands = candidates(text, caret, &["let", "const"], &[]);
        let items = rank(&cands, "co");
        // `co` itself is not offered; keywords and file words are
        assert!(!labels(&items).contains(&"co"));
        assert!(labels(&items).contains(&"counter"));
        assert!(labels(&items).contains(&"const"));
        assert!(labels(&items).contains(&"count_all"));
    }

    #[test]
    fn words_from_other_files_come_after_this_files() {
        let text = "alpha_one alpha_two al";
        let caret = text.chars().count();
        let cands = candidates(text, caret, &[], &["alpha_three"]);
        let items = rank(&cands, "al");
        assert_eq!(labels(&items), vec!["alpha_two", "alpha_one", "alpha_three"]);
    }

    #[test]
    fn numbers_and_short_words_are_no_candidates() {
        let cands = candidates("ab 123 12abc x_ value", 0, &[], &[]);
        let mut l: Vec<&str> = cands.iter().map(|c| c.label.as_str()).collect();
        l.sort();
        assert_eq!(l, vec!["value"]);
    }

    #[test]
    fn opening_filtering_and_closing_follow_the_caret() {
        let text = "foo_bar fob";
        let caret = text.chars().count();
        let mut s = Suggest::open(text, caret, &[], &[], false).unwrap();
        assert_eq!(s.start, 8);
        assert_eq!(labels(&s.items), vec!["foo_bar"]);
        // typing on narrows; a character that matches nothing closes
        let t2 = "foo_bar fobz";
        assert!(!s.update(t2, caret + 1));
        // not at the end of a word: no automatic suggestions
        assert!(Suggest::open("foo_bar fob()", 10, &[], &[], false).is_none());
        assert!(Suggest::open("foo_bar 123", 11, &[], &[], false).is_none());
        // forced (Ctrl+Space) with nothing typed lists everything
        let s = Suggest::open("foo_bar ", 8, &[], &[], true).unwrap();
        assert_eq!(labels(&s.items), vec!["foo_bar"]);
    }

    #[test]
    fn accepting_replaces_the_typed_part() {
        let mut t = String::from("let x = fo");
        let at = accept(&mut t, 8, 10, "foo_bar");
        assert_eq!(t, "let x = foo_bar");
        assert_eq!(at, 15);
        let mut t = String::from("日本 fo");
        assert_eq!(accept(&mut t, 3, 5, "foo"), 6);
        assert_eq!(t, "日本 foo");
    }
}

//! Find and replace over a whole project folder: which files are looked at, what matches in
//! them and what replacing does. Plain text work on files; nothing here knows the window.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};

/// Hits kept per search; more are counted as `truncated`.
pub(super) const MAX_HITS: usize = 5_000;
/// Files above this size are not looked into.
const MAX_BYTES: u64 = 2 << 20;
/// Folders that are never worth searching.
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", ".venv", "venv", "__pycache__", ".next", ".gradle", ".idea", ".build", "Pods", ".svn", ".hg"];

/// What to look for.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Query {
    pub text: String,
    pub case: bool,
    pub word: bool,
    /// `text` is a regular expression.
    pub regex: bool,
    /// Files to look in, comma-separated: `*.rs` (a pattern), `src/` (a folder), any other text (part
    /// of the path). Empty: every file.
    pub files: String,
    /// Files to leave out, in the same form.
    pub exclude: String,
}

/// One match: the line (from 0), its place in the line in characters, and the line as it is shown.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Hit {
    pub line: u32,
    pub start: u32,
    /// Where the match ends: the line (the same, unless the query spans lines) and the character in it.
    pub end_line: u32,
    pub end: u32,
    pub preview: String,
    /// The match in `preview`, in characters.
    pub shown: (u32, u32),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Results {
    pub files: Vec<FileHits>,
    pub total: usize,
    pub truncated: bool,
    /// Files whose text was looked at.
    pub scanned: usize,
    /// Why nothing was searched (a regular expression that does not parse).
    pub error: Option<String>,
}

/// A query ready to match lines with.
pub(super) struct Matcher {
    re: Regex,
    /// Matches are replaced by the text as it is, not as a template with `$1`.
    literal: bool,
    /// The query can match across lines (it holds a line break), so whole texts are matched, not lines.
    pub multi: bool,
    /// A plain, ASCII, case-matching text that a file must hold to be worth reading line by line.
    needle: Option<String>,
}

impl Matcher {
    pub(super) fn new(q: &Query) -> Result<Matcher, String> {
        if q.text.is_empty() {
            return Err(String::new());
        }
        let multi = q.text.contains('\n') || (q.regex && (q.text.contains("\\n") || q.text.contains("\\r") || q.text.contains("(?s")));
        let mut body = if q.regex { q.text.clone() } else { regex::escape(&q.text) };
        if multi {
            // a line break fits a Windows one as well
            body = if q.regex { body.replace("\\n", "(?:\\r?\\n)") } else { body.replace('\n', "\\r?\\n") };
        }
        let body = if q.word { format!(r"\b(?:{body})\b") } else { body };
        let re = RegexBuilder::new(&body).case_insensitive(!q.case).multi_line(true).size_limit(1 << 22).build().map_err(|e| e.to_string().lines().last().unwrap_or("").trim_start_matches("error: ").to_string())?;
        let needle = (!q.regex && q.case && !q.text.is_empty()).then(|| q.text.clone());
        Ok(Matcher { re, literal: !q.regex, multi, needle: needle.filter(|n| !n.contains('\n')) })
    }

    /// The matches in one line as byte ranges; empty matches (`^`, `a*`) are no matches.
    fn find_bytes(&self, line: &str) -> Vec<(usize, usize)> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        self.re.find_iter(line).filter(|m| !m.is_empty()).map(|m| (m.start(), m.end())).collect()
    }

    /// The matches in one line as character ranges.
    pub(super) fn find(&self, line: &str) -> Vec<(usize, usize)> {
        let bytes = self.find_bytes(line);
        if bytes.is_empty() {
            return bytes;
        }
        if line.is_ascii() {
            return bytes;
        }
        let at = |b: usize| line[..b].chars().count();
        bytes.into_iter().map(|(s, e)| (at(s), at(e))).collect()
    }

    /// Whether the text may hold a match (a quick no for files that cannot).
    fn may_match(&self, text: &str) -> bool {
        self.needle.as_ref().is_none_or(|n| text.contains(n.as_str()))
    }
}

/// The line cut for the result list: no indentation, at most about 160 characters around the match.
fn preview(line: &str, start: usize, end: usize) -> (String, (u32, u32)) {
    let chars: Vec<char> = line.trim_end_matches(['\r', '\n']).chars().collect();
    let end = end.min(chars.len());
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count().min(start);
    let from = start.saturating_sub(40).max(lead);
    let to = (from + 160).max(end).min(chars.len());
    let mut s: String = chars[from..to].iter().collect();
    let (mut a, mut b) = (start - from, end - from);
    if from > lead {
        s.insert(0, '…');
        (a, b) = (a + 1, b + 1);
    }
    if to < chars.len() {
        s.push('…');
    }
    (s, (a as u32, b as u32))
}

/// Every match in `text`, up to `limit`.
pub(super) fn search_text(text: &str, m: &Matcher, limit: usize) -> Vec<Hit> {
    let mut out = Vec::new();
    if !m.may_match(text) {
        return out;
    }
    if m.multi {
        return search_whole(text, m, limit);
    }
    for (n, line) in text.split('\n').enumerate() {
        for (s, e) in m.find(line) {
            let (shown, at) = preview(line, s, e);
            out.push(Hit { line: n as u32, start: s as u32, end_line: n as u32, end: e as u32, preview: shown, shown: at });
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

/// Where each line of `text` starts, in bytes.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect()
}

/// The line and the character in it of byte `at`.
fn place(text: &str, starts: &[usize], at: usize) -> (usize, usize) {
    let line = starts.partition_point(|s| *s <= at) - 1;
    (line, text[starts[line]..at].chars().count())
}

/// The matches of a query that can span lines.
fn search_whole(text: &str, m: &Matcher, limit: usize) -> Vec<Hit> {
    let starts = line_starts(text);
    let mut out = Vec::new();
    for found in m.re.find_iter(text).filter(|f| !f.is_empty()) {
        let ((l, c), (el, ec)) = (place(text, &starts, found.start()), place(text, &starts, found.end()));
        let line = text[starts[l]..].split('\n').next().unwrap_or("");
        // the first line of the match is what the list shows
        let to = if el == l { ec } else { line.trim_end_matches('\r').chars().count() };
        let (shown, at) = preview(line, c, to);
        out.push(Hit { line: l as u32, start: c as u32, end_line: el as u32, end: ec as u32, preview: shown, shown: at });
        if out.len() >= limit {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------- globs and .gitignore

/// Whether `text` fits the glob `pat`: `?` is one character, `*` any run without a `/`, `**` any run.
pub(super) fn glob(pat: &str, text: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') => {
                let deep = p.get(1) == Some(&b'*');
                let rest = &p[if deep { 2 } else { 1 }..];
                // `**/` also matches nothing at all: `**/a` fits `a`
                if deep && rest.first() == Some(&b'/') && go(&rest[1..], t) {
                    return true;
                }
                (0..=t.len()).any(|k| go(rest, &t[k..]) && (deep || !t[..k].contains(&b'/')))
            }
            Some(b'?') => t.first().is_some_and(|c| *c != b'/') && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(pat.as_bytes(), text.as_bytes())
}

#[derive(Debug)]
struct Rule {
    pat: String,
    neg: bool,
    dir_only: bool,
    /// Matches the path from the folder of the `.gitignore`, not just a name at any depth.
    anchored: bool,
}

/// The rules of one `.gitignore`.
#[derive(Debug, Default)]
pub(super) struct Ignore {
    rules: Vec<Rule>,
}

impl Ignore {
    pub(super) fn parse(text: &str) -> Ignore {
        let mut rules = Vec::new();
        for line in text.lines() {
            let l = line.trim_end();
            if l.trim().is_empty() || l.starts_with('#') {
                continue;
            }
            let (neg, l) = l.strip_prefix('!').map_or((false, l), |r| (true, r));
            let (dir_only, l) = l.strip_suffix('/').map_or((false, l), |r| (true, r));
            let anchored = l.contains('/');
            let pat = l.trim_start_matches('/').to_string();
            if !pat.is_empty() {
                rules.push(Rule { pat, neg, dir_only, anchored });
            }
        }
        Ignore { rules }
    }

    fn load(dir: &Path) -> Option<Ignore> {
        std::fs::read_to_string(dir.join(".gitignore")).ok().map(|t| Ignore::parse(&t))
    }

    /// What the rules say of an entry (`rel` from the folder of the file, with `/`): Some(true) leaves it
    /// out, Some(false) takes it back in, None says nothing. The last rule that fits wins.
    pub(super) fn verdict(&self, rel: &str, dir: bool) -> Option<bool> {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        self.rules.iter().rev().find(|r| (!r.dir_only || dir) && glob(&r.pat, if r.anchored { rel } else { name })).map(|r| !r.neg)
    }
}

/// Whether a file at `rel` is one the query asks for.
pub(super) fn wanted(include: &str, exclude: &str, rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    let matches = |tok: &str| {
        if tok.contains(['*', '?']) {
            let tok = tok.trim_start_matches("./");
            glob(tok, &rel) || (!tok.contains('/') && glob(tok, rel.rsplit('/').next().unwrap_or(&rel))) || glob(&format!("**/{tok}"), &rel)
        } else if let Some(dir) = tok.strip_suffix('/') {
            rel.starts_with(&format!("{dir}/")) || rel.contains(&format!("/{dir}/"))
        } else {
            rel.to_lowercase().contains(&tok.to_lowercase())
        }
    };
    let toks = |s: &str| s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect::<Vec<_>>();
    let (inc, exc) = (toks(include), toks(exclude));
    // a `!` in front of an include token leaves the files out too
    let (neg, inc): (Vec<_>, Vec<_>) = inc.into_iter().partition(|t| t.starts_with('!'));
    !exc.iter().chain(neg.iter()).any(|t| matches(t.trim_start_matches('!'))) && (inc.is_empty() || inc.iter().any(|t| matches(t)))
}

/// The text of a file to search in, or None for a file that is too large, not text or not UTF-8.
fn read_text(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The `.gitignore` files above a folder, each with the folder it is relative to.
type Rules = Vec<(PathBuf, Arc<Ignore>)>;

/// The files under `roots` that a search looks in, in name order: folders as listed, every
/// `.gitignore` on the way applied (the one in a folder rules over those above).
pub(super) fn project_files(roots: &[PathBuf], include: &str, exclude: &str, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots {
        // a folder, and the rules above it with the folder each is relative to
        let mut stack: Vec<(PathBuf, Rules)> = vec![(root.clone(), Vec::new())];
        while let Some((dir, mut rules)) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                return out;
            }
            if let Some(ig) = Ignore::load(&dir) {
                rules.push((dir.clone(), Arc::new(ig)));
            }
            let Ok(read) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = read.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            let mut dirs = Vec::new();
            for e in entries {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = e.path();
                let Ok(kind) = e.file_type() else { continue };
                let is_dir = kind.is_dir();
                if name == ".DS_Store" || (is_dir && SKIP_DIRS.contains(&name.as_str())) {
                    continue;
                }
                let ignored = rules.iter().fold(false, |acc, (base, ig)| {
                    let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    ig.verdict(&rel, is_dir).unwrap_or(acc)
                });
                if ignored {
                    continue;
                }
                if is_dir {
                    dirs.push(path);
                } else if kind.is_file() {
                    let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    if wanted(include, exclude, &rel) {
                        out.push(path);
                    }
                }
            }
            // pushed backwards so that the first folder is searched first
            stack.extend(dirs.into_iter().rev().map(|d| (d, rules.clone())));
        }
    }
    out
}

/// Looks for the query in every file of the project folders. Stops early, with what it has, when
/// `cancel` is set.
pub(super) fn search(roots: &[PathBuf], q: &Query, cancel: &AtomicBool) -> Results {
    let mut res = Results::default();
    let m = match Matcher::new(q) {
        Ok(m) => m,
        Err(e) => {
            res.error = Some(e).filter(|e| !e.is_empty());
            return res;
        }
    };
    for path in project_files(roots, &q.files, &q.exclude, cancel) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(text) = read_text(&path) else { continue };
        res.scanned += 1;
        let room = MAX_HITS - res.total;
        let mut hits = search_text(&text, &m, room + 1);
        if hits.is_empty() {
            continue;
        }
        if hits.len() > room {
            res.truncated = true;
            hits.truncate(room);
        }
        res.total += hits.len();
        res.files.push(FileHits { path, hits });
        if res.truncated {
            break;
        }
    }
    res
}

// ---------------------------------------------------------------- replacing

/// Which matches a replacement takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Only {
    All,
    /// The match on this line (from 0) that starts at this character, if it is still there.
    At(u32, u32),
}

/// How a replacement is made.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct With<'a> {
    pub text: &'a str,
    /// Matches in capitals are replaced by capitals, `Word` by `Word`, `word` by `word`.
    pub keep_case: bool,
}

/// `with` in the case of what it replaces: all capitals, all lower case, or a capital first.
pub(super) fn follow_case(matched: &str, with: &str) -> String {
    let letters: Vec<char> = matched.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return with.to_string();
    }
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        with.to_uppercase()
    } else if letters.iter().all(|c| c.is_lowercase()) {
        with.to_lowercase()
    } else if letters[0].is_uppercase() && letters[1..].iter().all(|c| c.is_lowercase()) {
        let mut cs = with.chars();
        cs.next().map(|f| f.to_uppercase().chain(cs.flat_map(|c| c.to_lowercase())).collect()).unwrap_or_default()
    } else {
        with.to_string()
    }
}

/// `text` with the matches replaced, and how many there were. A regular expression's replacement
/// may name groups (`$1`, `${name}`).
pub(super) fn replace_text(text: &str, m: &Matcher, with: With, only: Only) -> (String, usize) {
    if m.multi {
        return replace_whole(text, m, with, only);
    }
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        if let Only::At(l, _) = only {
            if l as usize != n {
                out.push_str(line);
                continue;
            }
        }
        // a line ends before its `\r`, so that `$` fits in files with Windows line ends
        let (line, cr) = line.strip_suffix('\r').map_or((line, ""), |l| (l, "\r"));
        let mut at = 0;
        let mut any = false;
        for caps in m.re.captures_iter(line) {
            let Some(found) = caps.get(0).filter(|f| !f.is_empty()) else { continue };
            if let Only::At(_, s) = only {
                if line[..found.start()].chars().count() != s as usize {
                    continue;
                }
            }
            let mut rep = String::new();
            if m.literal {
                rep.push_str(with.text);
            } else {
                caps.expand(with.text, &mut rep);
            }
            if with.keep_case {
                rep = follow_case(found.as_str(), &rep);
            }
            out.push_str(&line[at..found.start()]);
            out.push_str(&rep);
            at = found.end();
            count += 1;
            any = true;
        }
        out.push_str(if any { &line[at..] } else { line });
        out.push_str(cr);
    }
    (out, count)
}

/// [`replace_text`] for a query that spans lines.
fn replace_whole(text: &str, m: &Matcher, with: With, only: Only) -> (String, usize) {
    let starts = line_starts(text);
    let (mut out, mut at, mut count) = (String::with_capacity(text.len()), 0, 0);
    for caps in m.re.captures_iter(text) {
        let Some(found) = caps.get(0).filter(|f| !f.is_empty()) else { continue };
        if let Only::At(l, c) = only {
            if place(text, &starts, found.start()) != (l as usize, c as usize) {
                continue;
            }
        }
        let mut rep = String::new();
        if m.literal {
            rep.push_str(with.text);
        } else {
            caps.expand(with.text, &mut rep);
        }
        if with.keep_case {
            rep = follow_case(found.as_str(), &rep);
        }
        out.push_str(&text[at..found.start()]);
        out.push_str(&rep);
        at = found.end();
        count += 1;
    }
    out.push_str(&text[at..]);
    (out, count)
}

/// Replaces in the file on disk; how many matches it had. A file that is not text is left alone (0).
pub(super) fn replace_file(path: &Path, q: &Query, with: With, only: Only) -> Result<usize, String> {
    let m = Matcher::new(q)?;
    let Some(text) = read_text(path) else { return Ok(0) };
    let (new, count) = replace_text(&text, &m, with, only);
    if count > 0 {
        std::fs::write(path, new).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(count)
}

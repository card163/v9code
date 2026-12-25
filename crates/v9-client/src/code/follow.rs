//! What a name in the text points to: "go to definition" and the hover card. Given a place in a
//! file it finds the word there, works out what kind of reference it is (`$this->name`,
//! `Foo::name`, `new Foo`, a local variable, a plain call) and looks the declarations up, using
//! the types it can read from the text: `$this`, `new Foo()`, a typed parameter, `$x = Foo::make()`,
//! the return type of the method before it in a chain. No language server and no guessing at
//! what the text does not say: a receiver whose type is not known lists every member of that name.

use std::sync::Arc;

use super::*;

/// The text of a file the caret or pointer is in.
pub(super) struct Here<'a> {
    pub path: &'a Path,
    pub text: &'a str,
    pub lang: Lang,
    pub symbols: &'a Symbols,
    starts: Vec<usize>,
}

impl<'a> Here<'a> {
    pub(super) fn new(path: &'a Path, text: &'a str, lang: Lang, symbols: &'a Symbols) -> Here<'a> {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Here { path, text, lang, symbols, starts }
    }

    /// The line (from 0) a byte offset is on.
    pub(super) fn line_of(&self, at: usize) -> usize {
        self.starts.partition_point(|&s| s <= at).saturating_sub(1)
    }

    /// The bytes of a line, without its line end.
    fn line_range(&self, n: usize) -> (usize, usize) {
        let s = self.starts[n.min(self.starts.len() - 1)];
        let e = self.starts.get(n + 1).map_or(self.text.len(), |&e| e - 1);
        (s, if self.text[s..e].ends_with('\r') { e - 1 } else { e })
    }

    fn col_of(&self, at: usize) -> usize {
        let (s, _) = self.line_range(self.line_of(at));
        self.text[s..at].chars().count()
    }
}

/// Where declarations are looked up: the index of the project, except for the files that are open,
/// whose declarations come from the text in the editor.
pub(super) struct Lookup<'a> {
    pub index: &'a Index,
    pub live: Vec<(&'a Path, &'a [Arc<Def>])>,
}

impl Lookup<'_> {
    fn named(&self, name: &str) -> Vec<Arc<Def>> {
        let mut out: Vec<Arc<Def>> = self.index.named(name).iter().filter(|d| !self.live.iter().any(|(p, _)| *p == d.path.as_path())).cloned().collect();
        for (_, defs) in &self.live {
            out.extend(defs.iter().filter(|d| d.name == name).cloned());
        }
        out
    }
}

/// A word with what it points to.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Found {
    /// The byte range of the word.
    pub start: usize,
    pub end: usize,
    pub word: String,
    /// The receiver's type is not known: these are the members of that name, whatever they belong to.
    pub guess: bool,
    /// Where it is declared: the best first. Never empty.
    pub defs: Vec<Arc<Def>>,
}

struct Cx<'a> {
    h: &'a Here<'a>,
    look: &'a Lookup<'a>,
}

/// The word around byte `at` (the one that ends there counts too): letters, digits, `_` and `$`.
pub(super) fn word_at(text: &str, at: usize) -> Option<(usize, usize)> {
    if at > text.len() || !text.is_char_boundary(at) {
        return None;
    }
    let mut s = at;
    for (i, c) in text[..at].char_indices().rev() {
        if is_word_char(c) {
            s = i;
        } else {
            break;
        }
    }
    let mut e = at;
    for (i, c) in text[at..].char_indices() {
        if is_word_char(c) {
            e = at + i + c.len_utf8();
        } else {
            break;
        }
    }
    (e > s && text[s..e].chars().any(|c| c.is_alphanumeric() || c == '_')).then_some((s, e))
}

/// The kind of colour the byte is painted in, from the runs of the file.
pub(super) fn run_kind_at(runs: &[(usize, usize, Kind)], byte: usize) -> Option<Kind> {
    let i = runs.partition_point(|r| r.1 <= byte);
    runs.get(i).filter(|r| r.0 <= byte).map(|r| r.2)
}

/// Colours that are not names of anything: comments, strings, numbers and the words of the language.
pub(super) fn names_nothing(kind: Option<Kind>) -> bool {
    matches!(kind, Some(Kind::Comment | Kind::Str | Kind::Regex | Kind::Number | Kind::Keyword | Kind::Control | Kind::Html))
}

// ---------------------------------------------------------------- how a name is reached

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Access {
    /// Just the name.
    Free,
    /// `a.name`, `a->name`: the byte where the operator starts.
    Member(usize),
    /// `A::name`
    Static(usize),
    /// `new Name`
    New,
}

pub(super) fn access_before(text: &str, start: usize, lang: Lang) -> Access {
    let head = text[..start].trim_end_matches([' ', '\t']);
    let end = head.len();
    for op in ["?->", "->"] {
        if head.ends_with(op) {
            return Access::Member(end - op.len());
        }
    }
    if head.ends_with("::") {
        return Access::Static(end - 2);
    }
    if head.ends_with("?.") {
        return Access::Member(end - 2);
    }
    // in PHP a dot joins strings
    if lang != Lang::Php && head.ends_with('.') && !head.ends_with("..") && !head[..end - 1].chars().next_back().is_some_and(|c| c.is_ascii_digit()) {
        return Access::Member(end - 1);
    }
    if head.ends_with("new") && head[..end - 3].chars().next_back().is_none_or(|c| !is_word_char(c)) && end < start {
        return Access::New;
    }
    Access::Free
}

pub(super) fn skip_ws_back(text: &str, mut e: usize) -> usize {
    while e > 0 && text.as_bytes()[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    e
}

/// The word that ends at `end`.
pub(super) fn ident_before(text: &str, end: usize) -> (usize, usize) {
    let mut s = end;
    for (i, c) in text[..end].char_indices().rev() {
        if is_word_char(c) {
            s = i;
        } else {
            break;
        }
    }
    (s, end)
}

/// The bracket that opens the one that closes at `close` (`)` or `}`).
fn matching_open(text: &str, close: usize) -> Option<usize> {
    let (open_c, close_c) = if text.as_bytes()[close] == b')' { (b'(', b')') } else { (b'{', b'}') };
    let b = text.as_bytes();
    let mut depth = 0;
    let lowest = close.saturating_sub(4000);
    for i in (lowest..=close).rev() {
        if b[i] == close_c {
            depth += 1;
        } else if b[i] == open_c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- types

#[derive(Debug, Clone, PartialEq)]
enum Ty {
    /// The class the text is in (`$this`, `self`).
    Own,
    /// Its parent (`parent`, `super`).
    Parent,
    Named(String),
}

fn enclosing_type(h: &Here, line: usize) -> Option<usize> {
    h.symbols.path_at(line).into_iter().rev().find(|&i| h.symbols.get(i).kind.holds_methods())
}

fn own_class(h: &Here, line: usize) -> Option<String> {
    enclosing_type(h, line).map(|i| class_name(&h.symbols.get(i).name))
}

fn class_of(cx: &Cx, ty: &Ty, at: usize) -> Option<String> {
    let own = || own_class(cx.h, cx.h.line_of(at));
    match ty {
        Ty::Own => own(),
        Ty::Parent => {
            let me = own()?;
            let mut defs: Vec<Arc<Def>> = cx.look.named(&me).into_iter().filter(|d| d.kind.is_type()).collect();
            defs.sort_by_key(|d| d.path != cx.h.path);
            defs.iter().find_map(|d| d.bases.first().cloned())
        }
        Ty::Named(n) => Some(n.clone()),
    }
}

/// The type and the types it comes from, nearest first.
fn family(look: &Lookup, class: &str) -> Vec<String> {
    let mut out = vec![class.to_string()];
    let mut k = 0;
    while k < out.len() && out.len() < 16 {
        let name = out[k].clone();
        k += 1;
        for d in look.named(&name).iter().filter(|d| d.kind.is_type() || d.kind == DefKind::Impl) {
            for b in &d.bases {
                if !out.contains(b) {
                    out.push(b.clone());
                }
            }
        }
    }
    out
}

/// The members called `name` of the types in `fam`: those of the nearest type that has one.
fn members_named(look: &Lookup, fam: &[String], name: &str) -> Vec<Arc<Def>> {
    let mut v: Vec<Arc<Def>> = look.named(name).into_iter().filter(|d| matches!(d.kind, DefKind::Method | DefKind::Property | DefKind::Constant | DefKind::Function) && d.container.as_ref().is_some_and(|c| fam.contains(c))).collect();
    v.sort_by_key(|d| fam.iter().position(|c| Some(c) == d.container.as_ref()).unwrap_or(usize::MAX));
    if let Some(first) = v.first().map(|d| d.container.clone()) {
        v.retain(|d| d.container == first);
    }
    v
}

/// Generic wrappers that say nothing about what they hold: `Option<Foo>` is a `Foo` to follow.
const WRAPPERS: &[&str] = &["Option", "Result", "Box", "Rc", "Arc", "Promise", "Future", "Optional", "Task", "Awaitable", "Cow", "RefCell", "Mutex", "RwLock", "Ref"];

/// The class a type written in the text names: `?\App\Foo`, `&mut Foo<T>`, `Option<Foo>`, `Foo|null`.
/// The words `self`, `static` and `$this` are returned as `Self`. Types that are not named like a class
/// (`int`, `string`, `void`) are nothing.
fn type_named(raw: &str) -> Option<String> {
    let mut t = raw.trim();
    for _ in 0..3 {
        let head = t.split_once('<').map(|(h, _)| last_segment(h));
        match (head, t.split_once('<')) {
            (Some(h), Some((_, inner))) if WRAPPERS.contains(&h.as_str()) => {
                let mut depth = 0;
                let end = inner.find(|c| {
                    match c {
                        '<' => depth += 1,
                        '>' if depth == 0 => return true,
                        '>' => depth -= 1,
                        ',' if depth == 0 => return true,
                        _ => {}
                    }
                    false
                });
                t = inner[..end.unwrap_or(inner.len())].trim();
            }
            _ => break,
        }
    }
    let first = t.split('|').map(str::trim).find(|p| !p.is_empty() && !matches!(p.trim_start_matches('?'), "null" | "void" | "false" | "None" | "undefined"))?;
    let name = last_segment(first.trim_start_matches('?'));
    match name.as_str() {
        "self" | "static" | "$this" | "this" | "Self" => Some("Self".to_string()),
        _ if name.chars().next().is_some_and(char::is_uppercase) => Some(name),
        _ => None,
    }
}

/// What a function or method says it returns: after its parameters (`: Foo` or `-> Foo`), else `@return`.
fn return_type(d: &Def) -> Option<String> {
    let sig = &d.signature;
    let open = sig.find('(')?;
    let mut depth = 0;
    let close = sig[open..].char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
        None
    })?;
    let rest = sig[close + 1..].trim();
    let written = rest.strip_prefix("->").or_else(|| rest.strip_prefix(':')).map(|r| r.split(" where ").next().unwrap_or(r).trim().trim_end_matches("=>").trim());
    if let Some(t) = written.and_then(type_named) {
        return Some(t);
    }
    let (_, tags) = parse_doc(&d.doc);
    tags.iter().find(|(t, _)| t == "return" || t == "returns").and_then(|(_, b)| type_named(b.split_whitespace().next().unwrap_or("")))
}

/// What a property or field says it holds: the type next to its name, else `@var`.
fn property_type(d: &Def) -> Option<String> {
    let sig = &d.signature;
    let dollar = format!("${}", d.name);
    let (at, len) = match sig.find(&dollar) {
        Some(p) => (p, dollar.len()),
        None => (name_position(sig, &d.name)?, d.name.len()),
    };
    let after = sig[at + len..].trim_start();
    if let Some(r) = after.strip_prefix(':').filter(|_| !after.starts_with("::")) {
        if let Some(t) = type_named(r.split(['=', ',', ';']).next().unwrap_or("")) {
            return Some(t);
        }
    }
    let before = sig[..at].trim_end().trim_end_matches('&');
    if let Some(t) = before.rsplit(|c: char| c.is_whitespace()).next().and_then(type_named) {
        return Some(t);
    }
    let (_, tags) = parse_doc(&d.doc);
    tags.iter().find(|(t, _)| t == "var" || t == "type").and_then(|(_, b)| type_named(b.split_whitespace().next().unwrap_or("")))
}

/// The byte where `name` stands as a whole word in `s`.
fn name_position(s: &str, name: &str) -> Option<usize> {
    whole_words(s, name).into_iter().next()
}

/// The bytes where `name` stands as a whole word in `line`.
fn whole_words(line: &str, name: &str) -> Vec<usize> {
    let mut out = Vec::new();
    if name.is_empty() {
        return out;
    }
    let mut from = 0;
    while let Some(p) = line[from..].find(name) {
        let s = from + p;
        let e = s + name.len();
        from = e;
        let before = line[..s].chars().next_back();
        let after = line[e..].chars().next();
        if before.is_none_or(|c| !is_word_char(c)) && after.is_none_or(|c| !(c.is_alphanumeric() || c == '_')) {
            out.push(s);
        }
    }
    out
}

/// The type a call returns: a method of `class`, or (no class) a function.
fn call_type(cx: &Cx, class: Option<&str>, name: &str) -> Option<Ty> {
    let defs: Vec<Arc<Def>> = match class {
        Some(c) => members_named(cx.look, &family(cx.look, c), name),
        None => cx.look.named(name).into_iter().filter(|d| d.kind == DefKind::Function).collect(),
    };
    let t = defs.iter().find_map(|d| return_type(d))?;
    if t == "Self" {
        class.map(|c| Ty::Named(c.to_string()))
    } else {
        Some(Ty::Named(t))
    }
}

/// The type of the expression that ends right before `end`.
fn expr_type(cx: &Cx, end: usize, depth: u8) -> Option<Ty> {
    if depth > 6 {
        return None;
    }
    let text = cx.h.text;
    let end = skip_ws_back(text, end);
    let last = *text.as_bytes().get(end.checked_sub(1)?)?;
    match last {
        b')' => {
            let open = matching_open(text, end - 1)?;
            let (ns, ne) = ident_before(text, skip_ws_back(text, open));
            if ne > ns {
                let name = &text[ns..ne];
                match access_before(text, ns, cx.h.lang) {
                    Access::New => return Some(Ty::Named(last_segment(name))),
                    Access::Member(op) | Access::Static(op) => {
                        let recv = expr_type(cx, op, depth + 1)?;
                        let class = class_of(cx, &recv, ns)?;
                        return call_type(cx, Some(&class), name);
                    }
                    Access::Free => {
                        if let Some(t) = call_type(cx, None, name) {
                            return Some(t);
                        }
                        // `Foo(…)` makes a Foo in Python, Kotlin and Swift
                        return name.chars().next().is_some_and(char::is_uppercase).then(|| Ty::Named(name.to_string()));
                    }
                }
            }
            // `(new Foo())`
            let inner = text[open + 1..end - 1].trim_start();
            let name = last_segment(inner.strip_prefix("new ")?);
            (!name.is_empty()).then_some(Ty::Named(name))
        }
        b'}' => {
            // `Foo { … }` makes a Foo
            let open = matching_open(text, end - 1)?;
            let (ns, ne) = ident_before(text, skip_ws_back(text, open));
            (ne > ns && text[ns..].chars().next().is_some_and(char::is_uppercase)).then(|| Ty::Named(text[ns..ne].to_string()))
        }
        _ => {
            let (ns, ne) = ident_before(text, end);
            if ne <= ns {
                return None;
            }
            let w = &text[ns..ne];
            match w {
                "$this" | "this" | "self" | "Self" | "static" => return Some(Ty::Own),
                "parent" | "super" => return Some(Ty::Parent),
                _ => {}
            }
            match access_before(text, ns, cx.h.lang) {
                Access::New => Some(Ty::Named(w.to_string())),
                Access::Member(op) | Access::Static(op) => {
                    let recv = expr_type(cx, op, depth + 1)?;
                    let class = class_of(cx, &recv, ns)?;
                    let name = w.trim_start_matches('$');
                    let t = members_named(cx.look, &family(cx.look, &class), name).iter().find_map(|d| property_type(d))?;
                    Some(Ty::Named(if t == "Self" { class } else { t }))
                }
                Access::Free if w.chars().next().is_some_and(char::is_uppercase) => Some(Ty::Named(w.to_string())),
                Access::Free => var_type(cx, w, ns, depth + 1),
            }
        }
    }
}

/// The block a local name is looked for in: from the function the byte is in, else the whole file.
fn scope_start(h: &Here, line: usize) -> usize {
    h.symbols.path_at(line).into_iter().rev().find(|&i| matches!(h.symbols.get(i).kind, SymKind::Function | SymKind::Method)).map_or(0, |i| h.symbols.get(i).line as usize)
}

/// What the text says a variable is, looking up from the use at `at`: the closest typed parameter,
/// annotation or assignment.
fn var_type(cx: &Cx, name: &str, at: usize, depth: u8) -> Option<Ty> {
    let h = cx.h;
    let line = h.line_of(at);
    for n in (scope_start(h, line)..=line).rev() {
        let (ls, le) = h.line_range(n);
        let mut hits = whole_words(&h.text[ls..le], name);
        hits.reverse();
        for p in hits {
            let abs = ls + p;
            if abs >= at || matches!(access_before(h.text, abs, h.lang), Access::Member(_) | Access::Static(_)) {
                continue;
            }
            if let Some(t) = declared_type(cx, name, ls, abs, abs + name.len(), depth) {
                return Some(t);
            }
        }
    }
    None
}

/// The type written next to or assigned to the name at `s..e` (the line starts at `ls`).
fn declared_type(cx: &Cx, name: &str, ls: usize, s: usize, e: usize, depth: u8) -> Option<Ty> {
    let text = cx.h.text;
    // `Foo $x`, `Foo x`, `?Foo &$x`
    let before = text[ls..s].trim_end().trim_end_matches('&').trim_end().trim_end_matches("...").trim_end();
    if let Some(w) = before.rsplit(|c: char| !(is_word_char(c) || c == '\\')).next().filter(|w| !w.is_empty()) {
        let name = last_segment(w);
        if name.chars().next().is_some_and(char::is_uppercase) && !before.ends_with(['.', '>', ':']) {
            return Some(Ty::Named(name));
        }
    }
    let after = text[e..].trim_start_matches([' ', '\t']);
    // `x: Foo`, `x: &mut Foo`
    if let Some(r) = after.strip_prefix(':').filter(|_| !after.starts_with("::")) {
        let r = r.trim_start().trim_start_matches('&').trim_start();
        let r = r.strip_prefix("mut ").unwrap_or(r);
        if let Some(t) = type_named(r.split(['=', ',', ';', ')']).next().unwrap_or("")) {
            return Some(Ty::Named(t));
        }
    }
    // `x = expression`
    if after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>") {
        let from = text.len() - after.len() + 1;
        let to = statement_end(text, from);
        if text[from..to].trim().is_empty() {
            return None;
        }
        let _ = name;
        return expr_type(cx, to, depth);
    }
    None
}

/// Where the statement that starts at `from` ends: its `;`, or the end of the line when the next line
/// does not carry on the chain.
fn statement_end(text: &str, from: usize) -> usize {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let limit = (from + 1500).min(text.len());
    let mut i = from;
    while i < limit {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return i;
                }
            }
            b';' if depth == 0 => return i,
            b'\n' if depth == 0 => {
                let next = text[i + 1..].trim_start();
                if !(next.starts_with("->") || next.starts_with("?->") || next.starts_with("::") || (next.starts_with('.') && !next.starts_with(".."))) {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    limit
}

// ---------------------------------------------------------------- local names

/// The first place `word` is declared in the function around byte `at` (its parameters and the lines
/// above the use), or at the top of the file: where the variable is made. A place that only uses it
/// does not count.
pub(super) fn local_def(h: &Here, word: &str, at: usize) -> Option<Def> {
    let line = h.line_of(at);
    let from = scope_start(h, line);
    let comment = |t: &str| {
        let t = t.trim_start();
        t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || (t.starts_with('#') && !t.starts_with("#[") && h.lang != Lang::Rust)
    };
    // the lines of the header of the function: its parameters are declarations
    let header_end = if from > 0 || matches!(h.symbols.path_at(line).last().map(|&i| h.symbols.get(i).kind), Some(SymKind::Function | SymKind::Method)) {
        (from..(from + 8).min(h.starts.len())).find(|&n| {
            let (ls, le) = h.line_range(n);
            let t = h.text[ls..le].trim_end();
            t.contains('{') || t.ends_with(';') || t.ends_with(':')
        })
    } else {
        None
    };
    let passes: &[bool] = if from > 0 { &[false, true] } else { &[false] };
    for &top_only in passes {
        for n in if top_only { 0 } else { from }..=line {
            let (ls, le) = h.line_range(n);
            let t = &h.text[ls..le];
            if comment(t) || (top_only && indent_of(t) != 0) {
                continue;
            }
            for p in whole_words(t, word) {
                let abs = ls + p;
                if abs > at {
                    break;
                }
                if matches!(access_before(h.text, abs, h.lang), Access::Member(_) | Access::Static(_)) {
                    continue;
                }
                let in_params = !top_only && header_end.is_some_and(|e| n <= e) && {
                    let head = &h.text[h.line_range(from).0..abs];
                    head.matches('(').count() > head.matches(')').count()
                };
                if !(in_params || declares(t, p, word, h.lang)) {
                    continue;
                }
                return Some(Def {
                    name: word.to_string(),
                    kind: DefKind::Variable,
                    path: h.path.to_path_buf(),
                    line: n as u32,
                    col: t[..p].chars().count() as u32,
                    container: None,
                    signature: t.trim().trim_end_matches(['{', ';']).trim_end().to_string(),
                    doc: String::new(),
                    bases: Vec::new(),
                });
            }
        }
    }
    None
}

/// Whether the word at byte `p` of `line` makes the variable: it is assigned, comes after `let` or
/// `as`, has a type before it (`Foo $x`), or is on the left of a `let (a, b) = …`.
fn declares(line: &str, p: usize, word: &str, lang: Lang) -> bool {
    let after = line[p + word.len()..].trim_start();
    if (after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>")) || after.starts_with(":=") {
        return true;
    }
    let before = line[..p].trim_end();
    let prev: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
    if matches!(prev.as_str(), "let" | "const" | "var" | "val" | "mut" | "as" | "for" | "catch" | "global" | "use" | "my" | "auto") {
        return true;
    }
    // a type before it: `Foo $x`, `Exception $e`, `int x`
    if matches!(lang, Lang::Php | Lang::Java | Lang::CLike) && prev.chars().next().is_some_and(char::is_alphabetic) && !before.ends_with(['.', '>', ':']) && !matches!(prev.as_str(), "return" | "echo" | "print" | "throw" | "new" | "else" | "case" | "in" | "and" | "or" | "instanceof" | "yield" | "isset" | "unset" | "empty") {
        return true;
    }
    // `const { a, b } = x`, `let (a, b) = x`
    let t = line.trim_start();
    if ["let ", "const ", "var ", "val "].iter().any(|k| t.starts_with(k)) {
        let eq = line.find('=');
        return eq.is_some_and(|e| p < e);
    }
    // `a, b = f()`
    after.starts_with(',') && line[p..].contains(" = ") && lang == Lang::Python
}

// ---------------------------------------------------------------- resolving

fn followed_by_call(text: &str, end: usize) -> bool {
    text[end..].trim_start_matches([' ', '\t']).starts_with('(')
}

/// What the word at byte `at` points to; `None` when it is no name or nothing declares it.
pub(super) fn resolve_name(h: &Here, look: &Lookup, at: usize, kind: Option<Kind>) -> Option<Found> {
    let text = h.text;
    let (s, e) = word_at(text, at)?;
    let word = &text[s..e];
    if word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let cx = Cx { h, look };
    let found = |defs: Vec<Arc<Def>>, guess: bool| -> Option<Found> {
        let mut defs = defs;
        rank(&mut defs, h.path);
        (!defs.is_empty()).then(|| Found { start: s, end: e, word: word.to_string(), guess, defs })
    };
    // `$this`, `self`, `parent`: the class
    let followed_static = text[e..].trim_start().starts_with("::");
    let special = match word {
        "$this" | "this" | "self" | "Self" => Some(Ty::Own),
        "static" if followed_static => Some(Ty::Own),
        "parent" | "super" => Some(Ty::Parent),
        _ => None,
    };
    if let Some(ty) = special {
        let class = class_of(&cx, &ty, s)?;
        return found(look.named(&class).into_iter().filter(|d| d.kind.is_type()).collect(), false);
    }
    if names_nothing(kind) {
        return None;
    }
    let bare = word.trim_start_matches('$');
    // the declaration itself
    let (line, col) = (h.line_of(s), h.col_of(s) + usize::from(word.starts_with('$')));
    if let Some(d) = look.named(bare).into_iter().find(|d| d.kind != DefKind::Impl && d.path == h.path && d.line as usize == line && d.col as usize == col) {
        return found(vec![d], false);
    }
    let access = access_before(text, s, h.lang);
    let mut defs: Vec<Arc<Def>>;
    let mut guess = false;
    match access {
        Access::Member(op) | Access::Static(op) => {
            let known = expr_type(&cx, op, 0).and_then(|t| class_of(&cx, &t, s));
            match &known {
                Some(class) => defs = members_named(look, &family(look, class), bare),
                // the receiver is of a type this cannot tell: every member of that name is a candidate. A type that is
                // known but has no such member (`Vec::push`, a type of a library) is no reason to point at another one
                None => {
                    defs = look.named(bare).into_iter().filter(|d| matches!(d.kind, DefKind::Method | DefKind::Property | DefKind::Constant | DefKind::Function) && d.container.is_some()).collect();
                    // `module::function`, `Namespace\function`
                    if defs.is_empty() && matches!(access, Access::Static(_)) {
                        defs = look.named(bare).into_iter().filter(|d| d.container.is_none() && !matches!(d.kind, DefKind::Variable | DefKind::Impl)).collect();
                    }
                    guess = true;
                }
            }
        }
        Access::New => {
            defs = look.named(bare).into_iter().filter(|d| d.kind.is_type()).collect();
        }
        Access::Free => {
            let calls = followed_by_call(text, e);
            let lower = word.chars().next().is_some_and(|c| c.is_lowercase() || c == '_');
            if word.starts_with('$') || (lower && !calls) {
                if let Some(d) = local_def(h, word, s) {
                    return found(vec![Arc::new(d)], false);
                }
            }
            defs = look.named(bare).into_iter().filter(|d| d.kind.is_type() || (d.container.is_none() && matches!(d.kind, DefKind::Function | DefKind::Constant))).collect();
            // Java, C# and the like call the methods of their own class by the bare name
            if let (Some(class), true) = (own_class(h, line), matches!(h.lang, Lang::Java | Lang::CLike | Lang::Script)) {
                let own = members_named(look, &family(look, &class), bare);
                defs.splice(0..0, own);
            }
            // a closure called by its name: `$fn(…)`
            if defs.is_empty() && calls && (lower || word.starts_with('$')) {
                if let Some(d) = local_def(h, word, s) {
                    return found(vec![Arc::new(d)], false);
                }
            }
        }
    }
    found(defs, guess)
}

/// Same file first, then the nearest folder, then by place in the file; one entry for a place.
fn rank(defs: &mut Vec<Arc<Def>>, here: &Path) {
    let common = |p: &Path| p.components().zip(here.components()).take_while(|(a, b)| a == b).count();
    defs.sort_by(|a, b| (a.path != here, std::cmp::Reverse(common(&a.path)), &a.path, a.line).cmp(&(b.path != here, std::cmp::Reverse(common(&b.path)), &b.path, b.line)));
    defs.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.col == b.col);
    defs.truncate(30);
}

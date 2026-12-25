//! Where names are declared: the classes, functions, methods, properties and constants of a file,
//! each with its signature and the comment above it, and the index of them over a whole project.
//! What "go to definition" and the hover card look names up in (see `follow`). Plain text
//! analysis, in the same spirit as `symbols`: no language server, no `egui`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::*;

const MAX_SIGNATURE: usize = 320;
const MAX_DOC: usize = 1600;
/// Files above this size are not indexed: one that big is generated, and names nothing worth jumping to.
const MAX_INDEXED: u64 = 400_000;
const MAX_FILES: usize = 30_000;
const MAX_DEFS: usize = 400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DefKind {
    Class,
    Interface,
    Enum,
    Struct,
    Trait,
    Function,
    Method,
    Property,
    Constant,
    /// `impl Trait for Type`: no name of its own to go to, but it says `Type` has the members of `Trait`.
    Impl,
    /// A local variable or parameter: found in the text around the caret, never in the index.
    Variable,
}

impl DefKind {
    pub(super) fn is_type(self) -> bool {
        matches!(self, DefKind::Class | DefKind::Interface | DefKind::Enum | DefKind::Struct | DefKind::Trait)
    }

    /// The English word for it (translated where it is shown).
    pub(super) fn label(self) -> &'static str {
        match self {
            DefKind::Class => "class",
            DefKind::Interface => "interface",
            DefKind::Enum => "enum",
            DefKind::Struct => "struct",
            DefKind::Trait => "trait",
            DefKind::Function => "function",
            DefKind::Method => "method",
            DefKind::Property => "property",
            DefKind::Constant => "constant",
            DefKind::Impl => "impl",
            DefKind::Variable => "variable",
        }
    }
}

/// One declaration.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Def {
    /// The name as it is written after `->` or `::`: a PHP property `$uid` is `uid`.
    pub name: String,
    pub kind: DefKind,
    pub path: PathBuf,
    /// Where the name is: the line (from 0) and the column in characters.
    pub line: u32,
    pub col: u32,
    /// The class, struct, trait or `impl` type it is in.
    pub container: Option<String>,
    /// The declaration up to its body, on one line: `public function error($msg = ''): ResponseInterface`.
    pub signature: String,
    /// The comment above it, without the comment marks.
    pub doc: String,
    /// For a type: the names it extends, implements or uses.
    pub bases: Vec<String>,
}

impl Def {
    /// `Class::name` (`Class.name` where the language writes a dot), or the plain name.
    pub(super) fn full_name(&self) -> String {
        match &self.container {
            Some(c) => format!("{c}{}{}", if matches!(Lang::of(&self.path), Lang::Rust | Lang::Php) { "::" } else { "." }, self.name),
            None => self.name.clone(),
        }
    }
}

/// The languages whose declarations are found.
pub(super) fn supports(lang: Lang) -> bool {
    matches!(lang, Lang::Rust | Lang::Script | Lang::Python | Lang::CLike | Lang::Java | Lang::Php)
}

// ---------------------------------------------------------------- one file

/// The declarations of a file, in the order they appear. `symbols` are those of `text`.
pub(super) fn file_defs(path: &Path, text: &str, lang: Lang, symbols: &Symbols) -> Vec<Def> {
    if !supports(lang) {
        return Vec::new();
    }
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let taken: HashSet<u32> = (0..symbols.len()).map(|i| symbols.get(i).line).collect();
    let mut out: Vec<Def> = Vec::new();
    for i in 0..symbols.len() {
        let s = symbols.get(i);
        let line = lines.get(s.line as usize).copied().unwrap_or("");
        let is_impl = lang == Lang::Rust && s.name.starts_with("impl ");
        let kind = match s.kind {
            SymKind::Class => Some(DefKind::Class),
            SymKind::Interface => Some(DefKind::Interface),
            SymKind::Enum => Some(DefKind::Enum),
            SymKind::Struct => Some(DefKind::Struct),
            SymKind::Trait => Some(DefKind::Trait),
            // a function inside a function is local: found from the text around, not from the index
            SymKind::Function if !in_function(symbols, i) => Some(DefKind::Function),
            SymKind::Method if !in_function(symbols, i) => Some(DefKind::Method),
            _ => None,
        };
        let holder = s.kind.holds_methods().then(|| class_name(&s.name));
        let mut own = None;
        if let (true, Some((tr, _))) = (is_impl, s.name.strip_prefix("impl ").and_then(|r| r.rsplit_once(" for "))) {
            out.push(Def { name: class_name(&s.name), kind: DefKind::Impl, path: path.to_path_buf(), line: s.line, col: name_col(line, &class_name(&s.name)) as u32, container: None, signature: signature(&lines, s.line as usize, lang), doc: String::new(), bases: vec![last_segment(tr)] });
        }
        if let (Some(kind), false) = (kind, is_impl) {
            let signature = signature(&lines, s.line as usize, lang);
            let bases = if kind.is_type() { bases_of(&signature, lang) } else { Vec::new() };
            out.push(Def {
                name: s.name.clone(),
                kind,
                path: path.to_path_buf(),
                line: s.line,
                col: name_col(line, &s.name) as u32,
                container: container_of(symbols, i),
                doc: doc_of(&lines, s.line as usize, lang),
                signature,
                bases,
            });
            own = Some(out.len() - 1);
        }
        if let Some(holder) = holder {
            let uses = members(&lines, lang, symbols, i, &holder, path, &taken, &mut out);
            if let Some(at) = own {
                for u in uses {
                    if !out[at].bases.contains(&u) {
                        out[at].bases.push(u);
                    }
                }
            }
        }
    }
    top_level(&lines, lang, &taken, path, &mut out);
    out
}

/// The declarations of a file's text, analysed from scratch.
pub(super) fn defs_of_text(path: &Path, text: &str, lang: Lang) -> Vec<Def> {
    if !supports(lang) {
        return Vec::new();
    }
    let plain = tokens(text, lang);
    let scopes = Scopes::compute(text, lang, &plain);
    let symbols = Symbols::compute(text, lang, &scopes);
    file_defs(path, text, lang, &symbols)
}

fn in_function(symbols: &Symbols, i: usize) -> bool {
    std::iter::successors(symbols.parent(i), |&p| symbols.parent(p)).any(|p| matches!(symbols.get(p).kind, SymKind::Function | SymKind::Method))
}

/// The type a symbol is in (the nearest of its parents that holds methods).
fn container_of(symbols: &Symbols, i: usize) -> Option<String> {
    std::iter::successors(symbols.parent(i), |&p| symbols.parent(p)).find(|&p| symbols.get(p).kind.holds_methods()).map(|p| class_name(&symbols.get(p).name))
}

/// The name a type goes by: `impl<T> Show for Point<T>` is `Point`.
pub(super) fn class_name(symbol: &str) -> String {
    let rest = match symbol.strip_prefix("impl ") {
        Some(r) => r.rsplit_once(" for ").map_or(r, |(_, ty)| ty),
        None => symbol,
    };
    last_segment(rest)
}

/// The last name of a path (`\App\Models\User`, `a.b.C`, `std::fmt::Display<T>`), without generics.
pub(super) fn last_segment(raw: &str) -> String {
    let t = strip_generics(raw);
    let t = t.trim().trim_start_matches(['&', '?', '*']).trim_start();
    let t = t.strip_prefix("mut ").or_else(|| t.strip_prefix("dyn ")).unwrap_or(t).trim_start();
    let head: String = t.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '\\' | '.' | ':' | '$')).collect();
    head.rsplit(['\\', '.', ':']).find(|s| !s.is_empty()).unwrap_or("").to_string()
}

fn strip_generics(s: &str) -> String {
    let mut depth = 0;
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

pub(super) fn indent_of(line: &str) -> usize {
    let mut n = 0;
    for c in line.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4,
            _ => break,
        }
    }
    n
}

/// Words that stand right before the name of what they declare.
const DECLARES: &[&str] = &["fn", "function", "def", "func", "fun", "class", "struct", "enum", "trait", "interface", "type", "record", "object", "protocol", "extension", "actor", "const", "let", "var", "val", "static", "case", "namespace", "mod"];

/// Where `name` is written in `line` as the declared name (a column in characters): the whole word that
/// follows a declaring word, else the first whole word.
fn name_col(line: &str, name: &str) -> usize {
    if name.is_empty() {
        return 0;
    }
    let mut first: Option<usize> = None;
    let mut from = 0;
    while let Some(p) = line[from..].find(name) {
        let s = from + p;
        let e = s + name.len();
        from = e;
        let before = line[..s].chars().next_back();
        let after = line[e..].chars().next();
        let whole = before.is_none_or(|c| !is_word_char(c)) && after.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if !whole {
            continue;
        }
        let col = line[..s].chars().count();
        first.get_or_insert(col);
        let prev_word: String = line[..s].trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
        if DECLARES.contains(&prev_word.as_str()) {
            return col;
        }
    }
    first.unwrap_or(0)
}

// ---------------------------------------------------------------- signature and comment

/// Where a header stops, and whether it did: at the first `{` or `;` outside parentheses; a Python
/// header stops at its closing `:`. Strings are skipped over.
fn cut_header<'a>(piece: &'a str, depth: &mut i32, lang: Lang) -> (&'a str, bool) {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in piece.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' if lang != Lang::Rust || c == '"' => quote = Some(c),
            '(' | '[' => *depth += 1,
            ')' | ']' => *depth -= 1,
            '{' | ';' if *depth <= 0 => return (&piece[..i], true),
            _ => {}
        }
    }
    if lang == Lang::Python && *depth <= 0 && piece.ends_with(':') {
        return (&piece[..piece.len() - 1], true);
    }
    (piece, false)
}

/// What a header continues with on the next line.
const CONTINUES: &[&str] = &["{", "where", "extends", "implements", "throws", "->", ":", "=>", "use ", "with ", "permits"];

/// The declaration that starts on line `at`, without its body, on one line.
fn signature(lines: &[&str], at: usize, lang: Lang) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for k in at..(at + 8).min(lines.len()) {
        let piece = lines[k].trim();
        if piece.is_empty() {
            if depth > 0 {
                continue;
            }
            break;
        }
        let (head, stop) = cut_header(piece, &mut depth, lang);
        let head = head.trim();
        if !head.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(head);
        }
        if stop {
            break;
        }
        if depth <= 0 {
            let next = lines.get(k + 1).map(|l| l.trim());
            let more = next.is_some_and(|n| CONTINUES.iter().any(|c| n.starts_with(c))) || head.ends_with([',', '&', '|', '+']);
            if !more {
                break;
            }
        }
    }
    tidy(&out)
}

/// One line, single spaces, no space inside brackets, no comma before a closing one.
fn tidy(s: &str) -> String {
    let mut t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    for (from, to) in [("( ", "("), (" )", ")"), ("[ ", "["), (" ]", "]"), (",)", ")"), (",]", "]"), (" ,", ",")] {
        while t.contains(from) {
            t = t.replace(from, to);
        }
    }
    let t = t.trim_end_matches(['=', '>']).trim_end();
    let t = if s.trim_end().ends_with("=>") && !t.ends_with("=>") { format!("{t} =>") } else { t.to_string() };
    if t.chars().count() > MAX_SIGNATURE {
        let cut: String = t.chars().take(MAX_SIGNATURE).collect();
        format!("{cut}…")
    } else {
        t
    }
}

/// The comment right above line `at` (above its attributes), without comment marks; for Python the
/// docstring under the header.
fn doc_of(lines: &[&str], at: usize, lang: Lang) -> String {
    if lang == Lang::Python {
        if let Some(d) = python_docstring(lines, at) {
            return d;
        }
    }
    let mut k = at.min(lines.len());
    // attributes, decorators and annotations stand between the comment and what it is about
    while k > 0 {
        let t = lines[k - 1].trim();
        if (t.starts_with("#[") && lang != Lang::Python) || t.starts_with('@') {
            k -= 1;
        } else {
            break;
        }
    }
    if k == 0 {
        return String::new();
    }
    let last = lines[k - 1].trim();
    let mut body: Vec<String> = Vec::new();
    if last.ends_with("*/") && lang != Lang::Python {
        let mut j = k - 1;
        while !lines[j].trim_start().starts_with("/*") {
            if j == 0 || k - j > 120 {
                return String::new();
            }
            j -= 1;
        }
        body.extend(lines[j..k].iter().map(|l| strip_block_line(l)));
    } else {
        let mut j = k;
        while j > 0 && is_line_comment(lines[j - 1].trim(), lang) {
            body.push(strip_line_comment(lines[j - 1].trim()));
            j -= 1;
        }
        body.reverse();
    }
    finish_doc(body)
}

fn is_line_comment(t: &str, lang: Lang) -> bool {
    match lang {
        Lang::Python => t.starts_with('#'),
        Lang::Php => t.starts_with("//") || (t.starts_with('#') && !t.starts_with("#[")),
        _ => t.starts_with("//"),
    }
}

fn strip_line_comment(t: &str) -> String {
    let t = t.trim_start_matches(['/', '#', '!']);
    t.strip_prefix(' ').unwrap_or(t).trim_end().to_string()
}

fn strip_block_line(line: &str) -> String {
    let t = line.trim();
    let t = t.trim_start_matches("/**").trim_start_matches("/*!").trim_start_matches("/*");
    let t = t.trim_end().trim_end_matches("*/").trim_end();
    let t = t.trim_start();
    let t = t.strip_prefix('*').unwrap_or(t);
    t.strip_prefix(' ').unwrap_or(t).trim_end().to_string()
}

fn finish_doc(mut body: Vec<String>) -> String {
    while body.first().is_some_and(|l| l.trim().is_empty()) {
        body.remove(0);
    }
    while body.last().is_some_and(|l| l.trim().is_empty()) {
        body.pop();
    }
    let text = body.join("\n");
    if text.chars().count() > MAX_DOC {
        let cut: String = text.chars().take(MAX_DOC).collect();
        format!("{cut}…")
    } else {
        text
    }
}

/// `"""text"""` right under a `def` or `class` line.
fn python_docstring(lines: &[&str], at: usize) -> Option<String> {
    let header_end = (at..(at + 8).min(lines.len())).find(|&k| lines[k].trim_end().ends_with(':'))?;
    let mut k = header_end + 1;
    while lines.get(k)?.trim().is_empty() {
        k += 1;
    }
    let first = lines[k].trim();
    let open = ["\"\"\"", "'''"].into_iter().find(|q| first.starts_with(q))?;
    let mut body = Vec::new();
    let rest = &first[3..];
    if let Some(end) = rest.find(open) {
        body.push(rest[..end].trim().to_string());
    } else {
        body.push(rest.trim().to_string());
        for line in &lines[k + 1..lines.len().min(k + 60)] {
            let t = line.trim();
            if let Some(end) = t.find(open) {
                body.push(t[..end].trim().to_string());
                break;
            }
            body.push(t.to_string());
        }
    }
    let d = finish_doc(body);
    (!d.is_empty()).then_some(d)
}

/// A comment split for showing: the text, and the `@param`, `@return` … lines as (tag, rest).
pub(super) fn parse_doc(doc: &str) -> (String, Vec<(String, String)>) {
    let mut text: Vec<String> = Vec::new();
    let mut tags: Vec<(String, String)> = Vec::new();
    for line in doc.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('@') {
            let (tag, body) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            tags.push((tag.to_string(), body.trim().to_string()));
        } else if let Some(last) = tags.last_mut() {
            if !t.is_empty() {
                last.1.push(' ');
                last.1.push_str(t);
            }
        } else if !t.is_empty() || text.last().is_some_and(|l| !l.is_empty()) {
            text.push(t.to_string());
        }
    }
    while text.last().is_some_and(|l| l.is_empty()) {
        text.pop();
    }
    (text.join("\n"), tags)
}

// ---------------------------------------------------------------- what a type is made of

/// The names a type extends, implements or uses, from its header.
fn bases_of(sig: &str, lang: Lang) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let add = |out: &mut Vec<String>, raw: &str| {
        let n = last_segment(raw);
        if !n.is_empty() && n != "object" && !out.contains(&n) {
            out.push(n);
        }
    };
    if lang == Lang::Python {
        if let (Some(o), Some(c)) = (sig.find('('), sig.rfind(')')) {
            if o < c {
                for part in sig[o + 1..c].split(',').filter(|p| !p.contains('=')) {
                    add(&mut out, part);
                }
            }
        }
        return out;
    }
    let cleaned = strip_generics(sig);
    let mut listing = false;
    for w in cleaned.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty()) {
        match w {
            "extends" | "implements" => listing = true,
            "where" | "{" | "permits" | "throws" => listing = false,
            _ if listing => add(&mut out, w),
            _ => {}
        }
    }
    // `trait A: B + C`, `class A : B, C`
    if out.is_empty() && matches!(lang, Lang::Rust | Lang::CLike) {
        let mut depth = 0i32;
        let chars: Vec<(usize, char)> = cleaned.char_indices().collect();
        let colon = chars.iter().enumerate().find_map(|(k, &(i, c))| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ':' if depth == 0 && chars.get(k + 1).is_none_or(|n| n.1 != ':') && (k == 0 || chars[k - 1].1 != ':') => return Some(i),
                _ => {}
            }
            None
        });
        if let Some(p) = colon {
            for w in cleaned[p + 1..].split(|c: char| c.is_whitespace() || c == ',' || c == '+').filter(|w| !w.is_empty()) {
                if w == "where" {
                    break;
                }
                if !matches!(w, "public" | "private" | "protected" | "virtual" | "dyn" | "internal" | "&") {
                    add(&mut out, w);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- members of a type

/// Words that go before a member and say nothing about its name.
const MODIFIERS: &[&str] = &["public", "protected", "private", "static", "readonly", "final", "var", "abstract", "declare", "override", "internal", "open", "lateinit", "lazy", "export", "pub", "mut", "volatile", "transient", "synchronized", "virtual", "extern", "unsafe", "sealed", "new"];

/// The properties, constants and enum cases of the type that symbol `i` is, put in `out`. Returns
/// the names it uses (PHP `use SomeTrait;` in the body), which are bases of it.
#[allow(clippy::too_many_arguments)]
fn members(lines: &[&str], lang: Lang, symbols: &Symbols, i: usize, holder: &str, path: &Path, taken: &HashSet<u32>, out: &mut Vec<Def>) -> Vec<String> {
    let s = symbols.get(i);
    let mut uses = Vec::new();
    let first = s.line as usize + 1;
    let last = (s.end as usize).min(lines.len().saturating_sub(1));
    if first > last {
        return uses;
    }
    let children: Vec<(usize, usize)> = (0..symbols.len()).filter(|&k| symbols.parent(k) == Some(i)).map(|k| (symbols.get(k).line as usize, symbols.get(k).end as usize)).collect();
    let Some(body) = (first..=last).map(|n| lines[n]).find(|l| !l.trim().is_empty() && l.trim() != "{").map(indent_of) else {
        return uses;
    };
    let mut declared: HashSet<String> = HashSet::new();
    for n in first..=last {
        let line = lines[n];
        if taken.contains(&(n as u32)) || children.iter().any(|&(a, b)| n >= a && n <= b) || indent_of(line) != body {
            continue;
        }
        if lang == Lang::Php {
            if let Some(rest) = line.trim().strip_prefix("use ") {
                uses.extend(rest.trim_end_matches(';').split(',').map(last_segment).filter(|n| !n.is_empty()));
                continue;
            }
        }
        let Some((name, kind)) = member_of(line, lang, s.kind) else { continue };
        declared.insert(name.clone());
        let col = if lang == Lang::Php && kind == DefKind::Property { name_col(line, &format!("${name}")) + 1 } else { name_col(line, &name) };
        out.push(Def {
            col: col as u32,
            signature: tidy(line.trim().trim_end_matches([';', ',', '{']).trim_end()),
            doc: doc_of(lines, n, lang),
            name,
            kind,
            path: path.to_path_buf(),
            line: n as u32,
            container: Some(holder.to_string()),
            bases: Vec::new(),
        });
    }
    // properties that are only made in a method: `self.x = 1`, `this.x = 1`, `$this->x = 1`
    let prefix = match lang {
        Lang::Python => "self.",
        Lang::Script => "this.",
        Lang::Php => "$this->",
        _ => "",
    };
    if !prefix.is_empty() {
        for &(a, b) in &children {
            for (n, line) in lines.iter().enumerate().take(b.min(last) + 1).skip(a) {
                let Some(p) = line.find(prefix) else { continue };
                if line[..p].chars().next_back().is_some_and(is_word_char) {
                    continue;
                }
                let rest = &line[p + prefix.len()..];
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                let after = rest[name.len()..].trim_start();
                if name.is_empty() || !after.starts_with('=') || after.starts_with("==") || after.starts_with("=>") || !declared.insert(name.clone()) {
                    continue;
                }
                out.push(Def {
                    col: (line[..p].chars().count() + prefix.chars().count()) as u32,
                    signature: tidy(line.trim().trim_end_matches(';')),
                    name,
                    kind: DefKind::Property,
                    path: path.to_path_buf(),
                    line: n as u32,
                    container: Some(holder.to_string()),
                    doc: String::new(),
                    bases: Vec::new(),
                });
            }
        }
    }
    uses
}

/// The property, constant or enum case a line of a type's body declares: its name and kind.
fn member_of(line: &str, lang: Lang, holder: SymKind) -> Option<(String, DefKind)> {
    let mut t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || t.starts_with('}') || t.starts_with('{') || (t.starts_with('#') && lang != Lang::Python) {
        return None;
    }
    if lang == Lang::Python && t.starts_with('#') {
        return None;
    }
    // `@Input() name: string;`
    if t.starts_with('@') {
        let close = t.find(')')?;
        t = t[close + 1..].trim_start();
    }
    let toks = tokens_of(t);
    let word = |i: usize| match toks.get(i) {
        Some(Tok::Word(w)) => Some(*w),
        _ => None,
    };
    let mut i = 0;
    let (mut is_const, mut seen_static, mut seen_final, mut mods) = (false, false, false, 0);
    loop {
        match word(i) {
            Some("const") => is_const = true,
            Some("static") => seen_static = true,
            Some("final") => seen_final = true,
            Some(w) if MODIFIERS.contains(&w) => {}
            _ => break,
        }
        mods += 1;
        i += 1;
        // `pub(crate)`
        if toks.get(i) == Some(&Tok::Punct('(')) && word(i - 1) == Some("pub") {
            while let Some(t) = toks.get(i) {
                i += 1;
                if *t == Tok::Punct(')') {
                    break;
                }
            }
        }
    }
    let before_eq = |toks: &[Tok]| -> Option<String> {
        let stop = toks.iter().position(|t| matches!(t, Tok::Punct('=' | ';' | ':' | ',')) || *t == Tok::Punct('{')).unwrap_or(toks.len());
        toks[..stop].iter().rev().find_map(|t| if let Tok::Word(w) = t { Some(w.to_string()) } else { None })
    };
    let ident = |w: &str| w.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
    match lang {
        Lang::Php => {
            if toks.contains(&Tok::Word("function")) {
                return None;
            }
            if holder == SymKind::Enum && word(i) == Some("case") {
                return word(i + 1).map(|n| (n.to_string(), DefKind::Constant));
            }
            if is_const {
                return before_eq(&toks[i..]).map(|n| (n, DefKind::Constant));
            }
            let var = toks[i..].iter().find_map(|t| if let Tok::Word(w) = t { w.strip_prefix('$') } else { None })?;
            // a property has a modifier, and no call before it
            let at_var = toks.iter().position(|t| *t == Tok::Word(&format!("${var}")))?;
            (mods > 0 && !toks[..at_var].contains(&Tok::Punct('('))).then(|| (var.to_string(), DefKind::Property))
        }
        Lang::Rust => match holder {
            SymKind::Struct => {
                let n = word(i)?;
                (toks.get(i + 1) == Some(&Tok::Punct(':')) && toks.get(i + 2) != Some(&Tok::Punct(':')) && ident(n)).then(|| (n.to_string(), DefKind::Property))
            }
            SymKind::Enum => {
                let n = word(i)?;
                n.chars().next().is_some_and(char::is_uppercase).then(|| (n.to_string(), DefKind::Constant))
            }
            _ => is_const.then(|| word(i).map(|n| (n.to_string(), DefKind::Constant))).flatten(),
        },
        Lang::Script => {
            if toks.get(i) == Some(&Tok::Punct('#')) {
                i += 1;
            }
            let n = word(i)?;
            if !ident(n) || matches!(n, "constructor" | "return" | "if" | "for" | "while" | "switch" | "import" | "export" | "type" | "get" | "set" | "async" | "function") && toks.get(i + 1) != Some(&Tok::Punct('=')) && toks.get(i + 1) != Some(&Tok::Punct(':')) {
                return None;
            }
            let next = toks.get(i + 1);
            if holder == SymKind::Enum {
                return matches!(next, None | Some(Tok::Punct(',' | '='))).then(|| (n.to_string(), DefKind::Constant));
            }
            match next {
                Some(Tok::Punct('=')) if t.contains("=>") || t.contains("function") => Some((n.to_string(), DefKind::Method)),
                None | Some(Tok::Punct(';' | '=' | ':' | '?' | '!' | ',')) => Some((n.to_string(), if is_const { DefKind::Constant } else { DefKind::Property })),
                _ => None,
            }
        }
        Lang::Java | Lang::CLike => {
            if holder == SymKind::Enum {
                let n = word(i).filter(|n| *n != "case")?;
                return matches!(toks.get(i + 1), None | Some(Tok::Punct(',' | '(' | ';' | '='))).then(|| (n.to_string(), DefKind::Constant));
            }
            // Kotlin and Swift: `val name: T`, `private var x = 1`, `static let y = 2`
            if let Some(kw @ ("val" | "var" | "let")) = word(i) {
                let n = word(i + 1)?;
                let kind = if is_const || (kw != "var" && seen_static) { DefKind::Constant } else { DefKind::Property };
                return Some((n.to_string(), kind));
            }
            if t.ends_with(';') || t.ends_with('}') && t.contains(';') {
                if toks.contains(&Tok::Punct('(')) && toks.iter().position(|t| *t == Tok::Punct('(')) < toks.iter().position(|t| *t == Tok::Punct('=')) {
                    return None;
                }
                let words = toks[i..].iter().take_while(|t| !matches!(t, Tok::Punct('=' | ';' | '{'))).filter(|t| matches!(t, Tok::Word(_))).count();
                let n = before_eq(&toks[i..])?;
                // a type and a name at least
                if words < 2 || !ident(&n) {
                    return None;
                }
                let constant = is_const || (seen_final && seen_static);
                return Some((n, if constant { DefKind::Constant } else { DefKind::Property }));
            }
            // Go: `Name string`
            if holder == SymKind::Struct && lang == Lang::CLike && toks.len() >= 2 && !toks.contains(&Tok::Punct('(')) {
                if let (Some(n), Some(_)) = (word(0), word(1)) {
                    return ident(n).then(|| (n.to_string(), DefKind::Property));
                }
            }
            None
        }
        Lang::Python => {
            let n = word(0)?;
            let next = toks.get(1)?;
            let assigns = matches!(next, Tok::Punct('=')) && toks.get(2) != Some(&Tok::Punct('=')) || *next == Tok::Punct(':');
            let upper = n.chars().any(|c| c.is_alphabetic()) && !n.chars().any(char::is_lowercase);
            (assigns && ident(n) && !matches!(n, "def" | "class" | "return" | "if" | "for" | "while" | "import" | "from" | "else" | "elif" | "try" | "with" | "pass" | "raise" | "async" | "except")).then(|| (n.to_string(), if upper { DefKind::Constant } else { DefKind::Property }))
        }
        _ => None,
    }
}

/// The constants a file declares outside any type: `const MAX: u32 = 3;`, `define('X', 1);`.
fn top_level(lines: &[&str], lang: Lang, taken: &HashSet<u32>, path: &Path, out: &mut Vec<Def>) {
    for (n, line) in lines.iter().enumerate() {
        if line.trim().is_empty() || indent_of(line) != 0 || taken.contains(&(n as u32)) {
            continue;
        }
        let Some(name) = top_const(line.trim(), lang) else { continue };
        out.push(Def {
            col: name_col(line, &name) as u32,
            signature: tidy(line.trim().trim_end_matches([';', ','])),
            doc: doc_of(lines, n, lang),
            name,
            kind: DefKind::Constant,
            path: path.to_path_buf(),
            line: n as u32,
            container: None,
            bases: Vec::new(),
        });
    }
}

fn top_const(t: &str, lang: Lang) -> Option<String> {
    if lang == Lang::Php {
        if let Some(rest) = t.strip_prefix("define(") {
            let q = rest.chars().next().filter(|c| *c == '\'' || *c == '"')?;
            return rest[1..].split(q).next().filter(|n| !n.is_empty()).map(str::to_string);
        }
    }
    let toks = tokens_of(t);
    let word = |i: usize| match toks.get(i) {
        Some(Tok::Word(w)) => Some(*w),
        _ => None,
    };
    let mut i = 0;
    while matches!(word(i), Some("pub" | "export" | "declare" | "public" | "static" | "final" | "readonly" | "internal" | "private")) {
        i += 1;
        if toks.get(i) == Some(&Tok::Punct('(')) {
            while let Some(t) = toks.get(i) {
                i += 1;
                if *t == Tok::Punct(')') {
                    break;
                }
            }
        }
    }
    let upper = |n: &str| n.chars().any(|c| c.is_alphabetic()) && !n.chars().any(char::is_lowercase);
    match lang {
        Lang::Rust => match word(i) {
            Some("const") => word(i + 1).filter(|n| *n != "fn" && *n != "unsafe").map(str::to_string),
            Some("static") => word(i + 1).map(|n| if n == "mut" { word(i + 2).unwrap_or("") } else { n }).filter(|n| !n.is_empty()).map(str::to_string),
            _ => None,
        },
        Lang::Script => (word(i) == Some("const")).then(|| word(i + 1)).flatten().filter(|n| upper(n) && toks.get(i + 2) == Some(&Tok::Punct('='))).map(str::to_string),
        Lang::Php => (word(i) == Some("const")).then(|| word(i + 1)).flatten().map(str::to_string),
        Lang::Python => {
            let n = word(0)?;
            (upper(n) && toks.get(1) == Some(&Tok::Punct('=')) && toks.get(2) != Some(&Tok::Punct('='))).then(|| n.to_string())
        }
        Lang::Java | Lang::CLike => {
            if word(i) != Some("const") {
                return None;
            }
            let stop = toks.iter().position(|t| matches!(t, Tok::Punct('=' | ';')))?;
            toks[..stop].iter().rev().find_map(|t| if let Tok::Word(w) = t { Some(w.to_string()) } else { None })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- a whole project

#[derive(Clone)]
struct FileDefs {
    stamp: Option<watch::Stamp>,
    defs: Arc<Vec<Arc<Def>>>,
}

/// The declarations of all the files of a project, by name. Built in the background (see
/// [`Index::build`]) and never changed after: a newer one replaces it.
#[derive(Default)]
pub(super) struct Index {
    files: HashMap<PathBuf, FileDefs>,
    by_name: HashMap<String, Vec<Arc<Def>>>,
}

impl Index {
    /// Reads the files under `roots` (the folders a search looks in), keeping what `prev` has for the
    /// files that have not changed since. Stops early, with what it has, when `cancel` is set.
    pub(super) fn build(prev: &Index, roots: &[PathBuf], cancel: &AtomicBool) -> Index {
        let mut files: HashMap<PathBuf, FileDefs> = HashMap::new();
        let mut total = 0usize;
        for path in search::project_files(roots, "", "", cancel) {
            if cancel.load(Ordering::Relaxed) || files.len() >= MAX_FILES || total >= MAX_DEFS {
                break;
            }
            let lang = Lang::of(&path);
            if !supports(lang) {
                continue;
            }
            let stamp = watch::stamp(&path);
            if stamp.as_ref().is_some_and(|s| s.1 > MAX_INDEXED) {
                continue;
            }
            let entry = match prev.files.get(&path) {
                Some(f) if stamp.is_some() && f.stamp == stamp => f.clone(),
                _ => {
                    let Ok(text) = std::fs::read_to_string(&path) else { continue };
                    FileDefs { stamp, defs: Arc::new(defs_of_text(&path, &text, lang).into_iter().map(Arc::new).collect()) }
                }
            };
            total += entry.defs.len();
            files.insert(path, entry);
        }
        let mut by_name: HashMap<String, Vec<Arc<Def>>> = HashMap::new();
        for f in files.values() {
            for d in f.defs.iter() {
                by_name.entry(d.name.clone()).or_default().push(d.clone());
            }
        }
        Index { files, by_name }
    }

    /// The declarations with this name, in no particular order.
    pub(super) fn named(&self, name: &str) -> &[Arc<Def>] {
        self.by_name.get(name).map_or(&[], |v| v.as_slice())
    }

    #[cfg(test)]
    pub(super) fn file_count(&self) -> usize {
        self.files.len()
    }
}

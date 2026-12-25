//! The named blocks of a file (classes, functions, methods, markdown headings) and how they
//! nest: what the breadcrumbs above the text show for the caret. Plain text analysis.

use super::*;

const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SymKind {
    Class,
    Interface,
    Enum,
    Struct,
    Trait,
    Module,
    Function,
    Method,
    Heading,
    /// A key of a JSON or YAML file.
    Key,
    /// A `#region` comment and what it holds.
    Region,
}

impl SymKind {
    /// Functions declared inside one of these are methods.
    pub(super) fn holds_methods(self) -> bool {
        matches!(self, SymKind::Class | SymKind::Interface | SymKind::Enum | SymKind::Struct | SymKind::Trait)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Symbol {
    pub name: String,
    pub kind: SymKind,
    /// The line it is named on, and the last line of it.
    pub line: u32,
    pub end: u32,
    parent: u32,
}

/// The symbols of a file, in the order they start.
#[derive(Debug, Default, Clone)]
pub(super) struct Symbols {
    list: Vec<Symbol>,
}

impl Symbols {
    pub(super) fn compute(text: &str, lang: Lang, scopes: &Scopes) -> Symbols {
        match lang {
            Lang::Markdown => headings(text),
            Lang::Toml => toml_tables(text),
            Lang::Rust | Lang::Script | Lang::Python | Lang::CLike | Lang::Java | Lang::Php | Lang::Json | Lang::Yaml => {
                let mut s = by_blocks(text, lang, scopes);
                s.add_regions(scopes.marks());
                s.add_one_liners(text, lang);
                s
            }
            _ => Symbols::default(),
        }
    }

    /// Adds the `#region` comments, each in the innermost symbol around it, taking in the symbols inside it.
    fn add_regions(&mut self, marks: &[(FoldRange, String)]) {
        if marks.is_empty() {
            return;
        }
        let n = self.list.len();
        let mut all = std::mem::take(&mut self.list);
        for (k, (r, name)) in marks.iter().enumerate() {
            let me = n + k;
            let parent = (0..me).filter(|&i| all[i].line < r.open && all[i].end > r.last).max_by_key(|&i| all[i].line).map_or(NONE, |p| p as u32);
            for item in all.iter_mut().take(me) {
                if item.parent == parent && item.line > r.open && item.end <= r.last {
                    item.parent = me as u32;
                }
            }
            all.push(Symbol { name: name.clone(), kind: SymKind::Region, line: r.open, end: r.last, parent });
        }
        let mut order: Vec<usize> = (0..all.len()).collect();
        order.sort_by_key(|&i| (all[i].line, std::cmp::Reverse(all[i].end), i));
        let mut at = vec![0u32; all.len()];
        for (new, &old) in order.iter().enumerate() {
            at[old] = new as u32;
        }
        self.list = order
            .into_iter()
            .map(|i| {
                let mut s = all[i].clone();
                if s.parent != NONE {
                    s.parent = at[s.parent as usize];
                }
                s
            })
            .collect();
    }

    /// Adds what a block does not show: functions and types declared on one line, and the keys of a
    /// JSON or YAML file that hold a value instead of a block. Each goes into the symbol around it.
    fn add_one_liners(&mut self, text: &str, lang: Lang) {
        let keyed = matches!(lang, Lang::Json | Lang::Yaml);
        let lines: Vec<&str> = text.split('\n').collect();
        // a big data file would list thousands of keys
        if keyed && lines.len() > 3000 {
            return;
        }
        let taken: HashSet<u32> = self.list.iter().map(|s| s.line).collect();
        let mut extra: Vec<Symbol> = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            let t = line.trim();
            if taken.contains(&(n as u32)) || t.is_empty() || ["//", "#", "*", "/*", "use ", "import ", "from "].iter().any(|c| t.starts_with(c) && !(lang == Lang::Yaml && *c == "from ")) && !keyed {
                continue;
            }
            // the symbol this line is in: the innermost that started above and has not ended
            let parent = self.path_at(n).last().copied().filter(|&i| (self.list[i].line as usize) < n);
            let in_class = parent.is_some_and(|i| self.list[i].kind.holds_methods());
            let found = if keyed {
                key_of(line, lang).map(|k| (k, SymKind::Key))
            } else {
                one_liner(line, lang, in_class, parent.is_none_or(|i| !matches!(self.list[i].kind, SymKind::Function | SymKind::Method)))
            };
            // `namespace App;` and `mod x;` hold nothing: no symbol
            if let Some((name, kind)) = found.filter(|(_, k)| *k != SymKind::Module) {
                extra.push(Symbol { name, kind, line: n as u32, end: n as u32, parent: parent.map_or(NONE, |i| i as u32) });
            }
        }
        if extra.is_empty() {
            return;
        }
        // one list in text order, the parents renumbered
        let old = self.list.len();
        let mut all: Vec<(usize, Symbol)> = self.list.drain(..).enumerate().collect();
        all.extend(extra.into_iter().enumerate().map(|(k, s)| (old + k, s)));
        all.sort_by_key(|(i, s)| (s.line, *i));
        let mut at = vec![0u32; all.len()];
        for (new, (i, _)) in all.iter().enumerate() {
            at[*i] = new as u32;
        }
        self.list = all
            .into_iter()
            .map(|(_, mut s)| {
                if s.parent != NONE {
                    s.parent = at[s.parent as usize];
                }
                s
            })
            .collect();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.list.len()
    }

    pub(super) fn get(&self, i: usize) -> &Symbol {
        &self.list[i]
    }

    pub(super) fn parent(&self, i: usize) -> Option<usize> {
        let p = self.list[i].parent;
        (p != NONE).then_some(p as usize)
    }

    /// How deep symbol `i` is nested (0 at the top).
    pub(super) fn depth(&self, i: usize) -> usize {
        std::iter::successors(self.parent(i), |&p| self.parent(p)).count()
    }

    /// The symbols the caret is in on `line`, outermost first.
    pub(super) fn path_at(&self, line: usize) -> Vec<usize> {
        let mut at = self.list.partition_point(|s| s.line as usize <= line).checked_sub(1);
        // the last one to start may have ended already: then one of the blocks it is in holds the line
        while let Some(i) = at {
            if self.list[i].end as usize >= line {
                break;
            }
            at = self.parent(i);
        }
        let mut out: Vec<usize> = std::iter::successors(at, |&i| self.parent(i)).collect();
        out.reverse();
        out
    }

    /// The symbols next to `i` (that share its parent), `i` included, in order.
    pub(super) fn siblings(&self, i: usize) -> Vec<usize> {
        let parent = self.list[i].parent;
        (0..self.list.len()).filter(|&k| self.list[k].parent == parent).collect()
    }
}

/// Symbols from the blocks of the file: those whose first line declares something.
fn by_blocks(text: &str, lang: Lang, scopes: &Scopes) -> Symbols {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut list: Vec<Symbol> = Vec::new();
    let blocks: Vec<(usize, usize, Option<usize>)> = scopes.blocks().collect();
    // for each block: the symbol it is, or the one it is in
    let mut owner: Vec<u32> = Vec::with_capacity(blocks.len());
    for &(header, end, parent) in &blocks {
        let inherited = parent.map_or(NONE, |p| owner[p]);
        let line = lines.get(header).copied().unwrap_or("");
        // a block that does not span lines, and a second block that opens on the same line
        let fresh = end > header && list.last().is_none_or(|s| s.line as usize != header);
        let found = fresh.then(|| {
            let in_class = inherited != NONE && list[inherited as usize].kind.holds_methods();
            symbol_of(line, lang, in_class)
        });
        match found.flatten() {
            Some((name, kind)) => {
                list.push(Symbol { name, kind, line: header as u32, end: end as u32, parent: inherited });
                owner.push(list.len() as u32 - 1);
            }
            None => owner.push(inherited),
        }
    }
    Symbols { list }
}

/// The table headers of a TOML file (`[package]`, `[[bin]]`), each up to the next.
fn toml_tables(text: &str) -> Symbols {
    let mut list: Vec<Symbol> = Vec::new();
    let lines = text.split('\n').count();
    for (n, line) in text.split('\n').enumerate() {
        let t = line.trim();
        let Some(inner) = t.strip_prefix('[').and_then(|r| r.trim_end().strip_suffix(']')) else { continue };
        let name = inner.trim_matches(['[', ']']).trim().to_string();
        if name.is_empty() {
            continue;
        }
        if let Some(prev) = list.last_mut() {
            prev.end = n as u32 - 1;
        }
        list.push(Symbol { name, kind: SymKind::Module, line: n as u32, end: lines as u32 - 1, parent: NONE });
    }
    Symbols { list }
}

/// The key a JSON line (`"name": …`) or a YAML line (`name:`, `- name: x`) is for.
fn key_of(line: &str, lang: Lang) -> Option<String> {
    let t = line.trim_start();
    if lang == Lang::Json {
        // `{ "d": 2 }` and `[{ "d": 2 }`: the first key of an object that opens on the line
        let rest = t.trim_start_matches(['{', '[', ' ', '\t']).strip_prefix('"')?;
        let mut end = None;
        let mut esc = false;
        for (i, c) in rest.char_indices() {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                end = Some(i);
                break;
            }
        }
        let end = end?;
        return rest[end + 1..].trim_start().starts_with(':').then(|| rest[..end].to_string());
    }
    let mut t = t;
    while let Some(r) = t.strip_prefix("- ") {
        t = r.trim_start();
    }
    if t.starts_with('#') || t.starts_with('{') || t.starts_with('[') {
        return None;
    }
    let (key, quoted) = match t.chars().next()? {
        q @ ('"' | '\'') => {
            let end = t[1..].find(q)?;
            (&t[1..1 + end], true)
        }
        _ => (t.split(':').next()?, false),
    };
    let after = &t[if quoted { key.len() + 2 } else { key.len() }..];
    let ok = after.starts_with(':') && after[1..].chars().next().is_none_or(char::is_whitespace);
    (ok && !key.is_empty() && (quoted || !key.contains(char::is_whitespace))).then(|| key.to_string())
}

/// A function or type that is declared and finished on one line: `fn a() { 1 }`, `def f(): …`,
/// `public function g();`, `const h = () => 1;`. `top` is false inside a function, where a local
/// arrow function is no symbol.
fn one_liner(line: &str, lang: Lang, in_class: bool, top: bool) -> Option<(String, SymKind)> {
    let t = line.trim();
    let body = t.trim_end_matches(';').trim_end_matches(',');
    // `… { … }` is made to look like the start of a block
    if let Some(open) = body.find('{') {
        let balanced = body.matches('{').count() == body.matches('}').count();
        if balanced && body.ends_with('}') && !matches!(lang, Lang::Python) {
            return symbol_of(&format!("{} {{", &body[..open]), lang, in_class);
        }
        return None;
    }
    // no block: a bodiless declaration (`fn f();`, an abstract method), a Python `def`, an arrow
    let toks = tokens_of(t);
    let starts = |w: &str| matches!(toks.first(), Some(Tok::Word(x)) if *x == w);
    match lang {
        Lang::Python => (starts("def") || starts("class") || starts("async")).then(|| symbol_of(t, lang, in_class)).flatten(),
        Lang::Script => {
            let at = usize::from(starts("export"));
            let named = matches!((toks.get(at), toks.get(at + 1), toks.get(at + 2)), (Some(Tok::Word("const" | "let" | "var")), Some(Tok::Word(_)), Some(Tok::Punct('='))));
            if named && top && (t.contains("=>") || t.contains("function")) {
                if let Some(Tok::Word(n)) = toks.get(at + 1) {
                    return Some((n.to_string(), SymKind::Function));
                }
            }
            None
        }
        Lang::Rust | Lang::Php | Lang::Java | Lang::CLike if t.ends_with(';') => symbol_of(t, lang, in_class),
        _ => None,
    }
}

/// The headings of a markdown file, each in the one above it that is of a lower level.
fn headings(text: &str) -> Symbols {
    let mut list: Vec<Symbol> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new(); // (level, index)
    let mut fenced = false;
    let lines = text.split('\n').count();
    for (n, line) in text.split('\n').enumerate() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if fenced || !(1..=6).contains(&level) || !t[level..].starts_with(' ') {
            continue;
        }
        while let Some(&(l, i)) = stack.last() {
            if l < level {
                break;
            }
            list[i].end = n as u32 - 1;
            stack.pop();
        }
        let name = t[level..].trim().trim_end_matches('#').trim().to_string();
        list.push(Symbol { name, kind: SymKind::Heading, line: n as u32, end: lines as u32 - 1, parent: stack.last().map_or(NONE, |&(_, i)| i as u32) });
        stack.push((level, list.len() - 1));
    }
    Symbols { list }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Tok<'a> {
    Word(&'a str),
    Punct(char),
}

pub(super) fn tokens_of(line: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c.is_alphanumeric() || c == '_' || c == '$' {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if d.is_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(Tok::Word(&line[i..end]));
        } else if !c.is_whitespace() {
            out.push(Tok::Punct(c));
        }
    }
    out
}

/// Words that start a type, and what kind it is, for each language.
fn type_words(lang: Lang) -> &'static [(&'static str, SymKind)] {
    use SymKind::*;
    match lang {
        Lang::Rust => &[("struct", Struct), ("enum", Enum), ("trait", Trait), ("union", Struct), ("mod", Module)],
        Lang::Php => &[("class", Class), ("interface", Interface), ("trait", Trait), ("enum", Enum), ("namespace", Module)],
        Lang::Script => &[("class", Class), ("interface", Interface), ("enum", Enum), ("namespace", Module), ("module", Module)],
        Lang::Python => &[("class", Class)],
        Lang::Java => &[("class", Class), ("interface", Interface), ("enum", Enum), ("record", Class)],
        Lang::CLike => &[("class", Class), ("struct", Struct), ("interface", Interface), ("enum", Enum), ("namespace", Module), ("protocol", Interface), ("extension", Class), ("actor", Class), ("object", Class), ("record", Class)],
        _ => &[],
    }
}

/// The word that declares a function in `lang`.
fn fn_words(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Rust => &["fn"],
        Lang::Php | Lang::Script => &["function"],
        Lang::Python => &["def"],
        Lang::CLike => &["func", "fun", "function"],
        _ => &[],
    }
}

const NOT_A_NAME: &[&str] = &["extends", "implements", "where", "for", "in", "of", "with", "is", "as", "if", "else"];
/// Words that start a statement with parentheses and a block, which no function is called.
const CONTROL: &[&str] = &["if", "for", "foreach", "while", "switch", "catch", "else", "do", "try", "synchronized", "return", "new", "using", "lock", "when", "match", "elseif", "with", "unless", "function", "fn"];

/// What the first line of a block declares, if it does: its name and kind.
fn symbol_of(line: &str, lang: Lang, in_class: bool) -> Option<(String, SymKind)> {
    if matches!(lang, Lang::Json | Lang::Yaml) {
        return key_of(line, lang).map(|k| (k, SymKind::Key));
    }
    let toks = tokens_of(line);
    let word = |i: usize| match toks.get(i) {
        Some(Tok::Word(w)) => Some(*w),
        _ => None,
    };
    // `impl<T> Trait for Type {`
    if lang == Lang::Rust && toks.contains(&Tok::Word("impl")) {
        let at = line.find("impl").map_or(0, |p| p + 4);
        let rest = line[at..].split('{').next().unwrap_or("");
        let rest = rest.split(" where ").next().unwrap_or(rest).trim();
        let rest = if rest.starts_with('<') { skip_generics(rest) } else { rest };
        return (!rest.is_empty()).then(|| (format!("impl {}", rest.trim()), SymKind::Class));
    }
    for (i, t) in toks.iter().enumerate() {
        let Tok::Word(w) = t else { continue };
        // `Foo::class`, `foo.class`
        let after_member = i > 0 && matches!(toks[i - 1], Tok::Punct(':') | Tok::Punct('.'));
        if after_member {
            continue;
        }
        if let Some(&(_, kind)) = type_words(lang).iter().find(|(k, _)| k == w) {
            if let Some(name) = word(i + 1).filter(|n| !NOT_A_NAME.contains(n) && n.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')) {
                return Some((name.to_string(), kind));
            }
            continue;
        }
        // `type Name struct {` (Go)
        if lang == Lang::CLike && *w == "type" {
            if let (Some(name), Some(kind)) = (word(i + 1), word(i + 2)) {
                return match kind {
                    "struct" => Some((name.to_string(), SymKind::Struct)),
                    "interface" => Some((name.to_string(), SymKind::Interface)),
                    _ => None,
                };
            }
        }
        if fn_words(lang).contains(w) {
            let mut at = i + 1;
            // Go: `func (r *T) Name(`
            if lang == Lang::CLike && toks.get(at) == Some(&Tok::Punct('(')) {
                let mut depth = 0;
                while let Some(t) = toks.get(at) {
                    match t {
                        Tok::Punct('(') => depth += 1,
                        Tok::Punct(')') => {
                            depth -= 1;
                            if depth == 0 {
                                at += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    at += 1;
                }
            }
            // `function &name(` and `function* name(`
            while matches!(toks.get(at), Some(Tok::Punct('&' | '*'))) {
                at += 1;
            }
            // an anonymous function names nothing here; what it is assigned to may (below)
            if let Some(name) = word(at) {
                return Some((name.to_string(), if in_class { SymKind::Method } else { SymKind::Function }));
            }
        }
    }
    if matches!(lang, Lang::Script) {
        // `const name = (a) => {` and `export const name = function () {`
        let at = usize::from(word(0) == Some("export"));
        if let (Some("const" | "let" | "var"), Some(name), Some(Tok::Punct('='))) = (word(at), word(at + 1), toks.get(at + 2)) {
            if line.trim_end().ends_with('{') && (line.contains("=>") || line.contains("function")) {
                return Some((name.to_string(), SymKind::Function));
            }
        }
    }
    if matches!(lang, Lang::Script | Lang::Java | Lang::CLike) {
        return declared_by_call_shape(line, &toks, in_class);
    }
    None
}

/// `[modifiers] [type] name(args) [: type] {` is a function or method, whatever the language
/// calls it (Java, C, C#, a class body in JavaScript).
fn declared_by_call_shape(line: &str, toks: &[Tok], in_class: bool) -> Option<(String, SymKind)> {
    let trimmed = line.trim_end();
    if !trimmed.ends_with('{') {
        return None;
    }
    let open = toks.iter().position(|t| *t == Tok::Punct('('))?;
    let Tok::Word(name) = *toks.get(open.checked_sub(1)?)? else { return None };
    if CONTROL.contains(&name) || name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    // what stands before the name is modifiers and types, never an assignment or a call
    if toks[..open - 1].iter().any(|t| matches!(t, Tok::Punct('=' | '(' | ')' | ';' | '{' | '}' | '.' | '!' | '+' | '-')) || matches!(t, Tok::Word(w) if CONTROL.contains(w))) {
        return None;
    }
    // the parentheses close before the block opens
    let mut depth = 0i32;
    let mut closed = false;
    for t in &toks[open..] {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    closed = true;
                    break;
                }
            }
            _ => {}
        }
    }
    (closed && depth == 0).then(|| (name.to_string(), if in_class { SymKind::Method } else { SymKind::Function }))
}

/// `rest` without the `<…>` it starts with.
fn skip_generics(rest: &str) -> &str {
    let mut depth = 0;
    for (i, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return rest[i + 1..].trim_start();
                }
            }
            _ => {}
        }
    }
    rest
}

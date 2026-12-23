//! Languages and the syntax scanner that colours them.

use super::*;

// ---------------------------------------------------------------- syntax colours

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Script, // JavaScript / TypeScript
    Python,
    CLike, // C, C++, Go, Swift, Kotlin, C#
    Java,
    Php,
    Json,
    Toml,
    Yaml,
    Markdown,
    Shell,
    Web, // HTML, XML, CSS
    Plain,
}

impl Lang {
    pub fn of(path: &Path) -> Lang {
        // `.env`, `.env.example`, `prod.env`: lines of `KEY=value` with `#` comments
        let file = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if file == ".env" || file.starts_with(".env.") || file.ends_with(".env") {
            return Lang::Shell;
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "rs" => Lang::Rust,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => Lang::Script,
            "py" => Lang::Python,
            "java" => Lang::Java,
            "php" | "phtml" | "php5" | "php7" | "phps" => Lang::Php,
            "c" | "h" | "cc" | "cpp" | "hpp" | "go" | "swift" | "kt" | "cs" => Lang::CLike,
            "json" | "jsonc" => Lang::Json,
            "toml" => Lang::Toml,
            "yml" | "yaml" => Lang::Yaml,
            "md" | "markdown" => Lang::Markdown,
            "sh" | "bash" | "zsh" => Lang::Shell,
            "html" | "htm" | "xml" | "css" | "svg" => Lang::Web,
            _ => Lang::Plain,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Lang::Rust => "Rust",
            Lang::Script => "JavaScript / TypeScript",
            Lang::Python => "Python",
            Lang::CLike => "C-like",
            Lang::Java => "Java",
            Lang::Php => "PHP",
            Lang::Json => "JSON",
            Lang::Toml => "TOML",
            Lang::Yaml => "YAML",
            Lang::Markdown => "Markdown",
            Lang::Shell => "Shell",
            Lang::Web => "HTML / CSS",
            Lang::Plain => "Plain text",
        }
    }

    pub(crate) fn keywords(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
                "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
            ],
            Lang::Script => &[
                "async", "await", "break", "case", "catch", "class", "const", "continue", "default", "delete", "else", "export", "extends", "false", "finally", "for", "from", "function", "if", "import", "in", "instanceof", "interface",
                "let", "new", "null", "of", "return", "static", "super", "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var", "void", "while", "yield",
                // TypeScript
                "abstract", "any", "as", "boolean", "declare", "enum", "implements", "keyof", "namespace", "never", "number", "private", "protected", "public", "readonly", "string", "unknown", "debugger", "do", "with",
            ],
            Lang::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not",
                "or", "pass", "raise", "return", "True", "try", "while", "with", "yield", "self", "cls",
            ],
            Lang::CLike => &[
                "break", "case", "catch", "class", "const", "continue", "default", "do", "else", "enum", "false", "final", "for", "func", "go", "if", "import", "interface", "namespace", "new", "null", "package", "private", "public",
                "return", "static", "struct", "switch", "this", "throw", "true", "try", "var", "void", "while",
                // C and C++
                "auto", "bool", "char", "double", "extern", "float", "inline", "int", "long", "nullptr", "operator", "override", "short", "signed", "sizeof", "template", "typedef", "typename", "union", "unsigned", "using",
                "virtual", "delete", "protected", "internal", "abstract",
                // Go, Kotlin and Swift
                "chan", "defer", "fallthrough", "goto", "fun", "val", "let", "guard", "when", "object", "extension", "lateinit",
            ],
            Lang::Java => &[
                "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue", "default", "do", "double", "else", "enum", "extends", "false", "final", "finally", "float", "for", "if",
                "implements", "import", "instanceof", "int", "interface", "long", "native", "new", "null", "package", "private", "protected", "public", "return", "short", "static", "super", "switch", "synchronized", "this", "throw",
                "throws", "transient", "true", "try", "var", "void", "volatile", "while", "record", "yield",
            ],
            Lang::Php => &[
                "abstract", "and", "array", "as", "break", "callable", "case", "catch", "class", "clone", "const", "continue", "declare", "default", "do", "echo", "else", "elseif", "empty", "enddeclare", "endfor", "endforeach",
                "endif", "endswitch", "endwhile", "enum", "extends", "false", "final", "finally", "fn", "for", "foreach", "function", "global", "if", "implements", "include", "include_once", "instanceof", "insteadof", "interface",
                "isset", "list", "match", "namespace", "new", "null", "or", "print", "private", "protected", "public", "readonly", "require", "require_once", "return", "static", "switch", "throw", "trait", "true", "try", "unset",
                "use", "var", "while", "xor", "yield", "self", "parent", "int", "float", "bool", "string", "object", "mixed", "void", "never",
                "iterable", "exit", "die", "goto", "eval", "__halt_compiler",
            ],
            Lang::Json | Lang::Toml | Lang::Yaml => &["true", "false", "null"],
            Lang::Shell => &["case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in", "then", "while", "export", "local", "return"],
            Lang::Markdown | Lang::Web | Lang::Plain => &[],
        }
    }

    /// The keywords that steer the flow of a program (`if`, `return`, `try` …): coloured apart from
    /// the ones that declare things. PHP sorts its own words, see `php_word`.
    pub(crate) fn control(self) -> &'static [&'static str] {
        match self {
            Lang::Rust => &["await", "break", "continue", "else", "for", "if", "in", "loop", "match", "return", "while"],
            Lang::Script => &[
                "await", "break", "case", "catch", "continue", "default", "do", "else", "export", "finally", "for", "from", "if", "import", "return", "switch", "throw", "try", "while", "yield",
            ],
            Lang::Python => &[
                "assert", "await", "break", "continue", "elif", "else", "except", "finally", "for", "from", "if", "import", "pass", "raise", "return", "try", "while", "with", "yield",
            ],
            Lang::CLike => &["break", "case", "catch", "continue", "default", "defer", "do", "else", "fallthrough", "for", "goto", "guard", "if", "return", "switch", "throw", "try", "when", "while"],
            Lang::Java => &["break", "case", "catch", "continue", "default", "do", "else", "finally", "for", "if", "return", "switch", "throw", "try", "while", "yield"],
            Lang::Shell => &["case", "do", "done", "elif", "else", "esac", "fi", "for", "if", "in", "return", "then", "while"],
            _ => &[],
        }
    }

    pub(super) fn line_comments(self) -> &'static [&'static str] {
        match self {
            Lang::Rust | Lang::Script | Lang::CLike | Lang::Java => &["//"],
            Lang::Php => &["//", "#"],
            Lang::Python | Lang::Toml | Lang::Yaml | Lang::Shell => &["#"],
            _ => &[],
        }
    }

    pub(super) fn block_comment(self) -> Option<(&'static str, &'static str)> {
        match self {
            Lang::Rust | Lang::Script | Lang::CLike | Lang::Java | Lang::Php => Some(("/*", "*/")),
            Lang::Web => Some(("<!--", "-->")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Comment,
    Str,
    /// A JavaScript pattern: `/ab+c/gi`.
    Regex,
    Number,
    Keyword,
    Type,
    Heading,
    /// `if`, `return`, `throw`: the keywords that steer the flow (PHP).
    Control,
    /// A function or method that is called or declared (PHP).
    Function,
    /// A variable, parameter or property: `$x` in PHP, any lower-case name in the other languages.
    Variable,
    /// A constant: `CURLOPT_TIMEOUT`, `self::MAX`, `Status::Active` (PHP).
    Constant,
    /// Text outside `<?php … ?>`: not code, painted in the plain colour.
    Html,
    /// A bracket, with how deep it is nested (see `brackets`).
    Bracket(u8),
}

pub(super) fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(super) fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The coloured runs of `text` as `(start, end, kind)` byte ranges, in order; everything between
/// them is plain. A small hand-written scanner: comments, strings, numbers, keywords, and
/// capitalised names as types. Good enough to read code by, never wrong about where a
/// string or comment ends on a line.
pub fn tokens(text: &str, lang: Lang) -> Vec<(usize, usize, Kind)> {
    if lang == Lang::Markdown {
        return markdown_tokens(text);
    }
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // PHP files are HTML with code in `<?php … ?>`; everything else is all code
    let mut in_php = lang != Lang::Php;
    let starts = |i: usize, pat: &str| b[i..].starts_with(pat.as_bytes());
    while i < b.len() {
        let c = b[i];
        if lang == Lang::Php {
            if !in_php {
                match php_open_tag(text, i) {
                    Some((at, len)) => {
                        if at > i {
                            out.push((i, at, Kind::Html));
                        }
                        out.push((at, at + len, Kind::Keyword));
                        i = at + len;
                        in_php = true;
                    }
                    None => {
                        out.push((i, b.len(), Kind::Html));
                        i = b.len();
                    }
                }
                continue;
            }
            if starts(i, "?>") {
                out.push((i, i + 2, Kind::Keyword));
                i += 2;
                in_php = false;
                continue;
            }
        }
        if let Some((open, close)) = lang.block_comment() {
            if starts(i, open) {
                let end = text[i + open.len()..].find(close).map(|e| i + open.len() + e + close.len()).unwrap_or(b.len());
                out.push((i, end, Kind::Comment));
                i = end;
                continue;
            }
        }
        // `#[` starts an attribute in PHP, not a comment
        if let Some(lc) = lang.line_comments().iter().find(|lc| starts(i, lc) && !(lang == Lang::Php && **lc == "#" && starts(i, "#["))) {
            // `//` is not a comment in a URL
            if !(*lc == "//" && i > 0 && b[i - 1] == b':') {
                let mut end = text[i..].find('\n').map(|e| i + e).unwrap_or(b.len());
                if lang == Lang::Php {
                    // a line comment ends at `?>`
                    end = text[i..end].find("?>").map_or(end, |e| i + e);
                }
                out.push((i, end, Kind::Comment));
                i = end;
                continue;
            }
        }
        match c {
            b'"' | b'`' | b'\'' => {
                if (lang == Lang::Python && (starts(i, "\"\"\"") || starts(i, "'''"))) || (lang == Lang::Java && starts(i, "\"\"\"")) {
                    let q = &text[i..i + 3];
                    let end = text[i + 3..].find(q).map(|e| i + 3 + e + 3).unwrap_or(b.len());
                    out.push((i, end, Kind::Str));
                    i = end;
                    continue;
                }
                if lang == Lang::Rust && c == b'\'' {
                    // 'a' and '\n' are characters; 'a in `&'a str` is a lifetime
                    let rest = &text[i + 1..];
                    let len = if rest.starts_with('\\') {
                        rest.find('\'').filter(|e| *e <= 8)
                    } else {
                        rest.chars().next().filter(|ch| *ch != '\'' && rest[ch.len_utf8()..].starts_with('\'')).map(|ch| ch.len_utf8())
                    };
                    match len {
                        Some(l) => {
                            out.push((i, i + 1 + l + 1, Kind::Str));
                            i += l + 2;
                        }
                        None => i += 1,
                    }
                    continue;
                }
                if c == b'\'' && matches!(lang, Lang::Plain | Lang::Web) {
                    i += 1; // an apostrophe in prose
                    continue;
                }
                let mut j = i + 1;
                while j < b.len() && b[j] != c && (b[j] != b'\n' || c == b'`' || matches!(lang, Lang::Rust | Lang::Php)) {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let end = (j + 1).min(b.len());
                let end = if j < b.len() && b[j] == b'\n' { j } else { end };
                out.push((i, end, Kind::Str));
                i = end;
            }
            // PHP: `<<<EOT … EOT;` and `<<<'EOT' … EOT;`
            b'<' if lang == Lang::Php && starts(i, "<<<") => match heredoc_end(text, i) {
                Some(end) => {
                    out.push((i, end, Kind::Str));
                    i = end;
                }
                None => i += 3,
            },
            // JavaScript: `/ab+c/gi` is a pattern where an operand may stand, else a division
            b'/' if lang == Lang::Script && regex_allowed(b, i) => match regex_end(b, i) {
                Some(end) => {
                    out.push((i, end, Kind::Regex));
                    i = end;
                }
                None => i += 1,
            },
            b'0'..=b'9' if i == 0 || !is_ident(b[i - 1]) => {
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || (b[j] == b'.' && j + 1 < b.len() && b[j + 1].is_ascii_digit())) {
                    j += 1;
                }
                out.push((i, j, Kind::Number));
                i = j;
            }
            _ if is_ident_start(c) => {
                let mut j = i + 1;
                while j < b.len() && is_ident(b[j]) {
                    j += 1;
                }
                let word = &text[i..j];
                if lang == Lang::Php {
                    out.extend(php_word(text, i, j));
                } else if lang.control().contains(&word) {
                    out.push((i, j, Kind::Control));
                } else if lang.keywords().contains(&word) {
                    out.push((i, j, Kind::Keyword));
                } else if let Some(kind) = code_word(text, i, j, lang) {
                    out.push((i, j, kind));
                }
                i = j;
            }
            _ => i += if c < 0x80 { 1 } else { text[i..].chars().next().map_or(1, char::len_utf8) },
        }
    }
    out
}

/// How a word that is no keyword is coloured in the languages other than PHP: capitals make a
/// constant (`MAX_LEN`) or, with lower case among them, a type; a name followed by `(` (or by `!(` in
/// Rust, a macro) or declared with `fn`, `def`, `func` … is a function. Variables stay plain.
fn code_word(text: &str, i: usize, j: usize, lang: Lang) -> Option<Kind> {
    if matches!(lang, Lang::Json | Lang::Toml | Lang::Yaml | Lang::Shell | Lang::Plain | Lang::Web | Lang::Markdown) {
        return None;
    }
    let b = text.as_bytes();
    let word = &text[i..j];
    if b[i].is_ascii_uppercase() {
        if is_constant_name(word) {
            return Some(Kind::Constant);
        }
        return word.bytes().any(|x| x.is_ascii_lowercase()).then_some(Kind::Type);
    }
    // a module or namespace path: `std::fmt`, `System::IO`
    if b[j..].starts_with(b"::") && b.get(j + 2) != Some(&b'<') && matches!(lang, Lang::Rust | Lang::CLike) {
        return Some(Kind::Type);
    }
    let macro_call = lang == Lang::Rust && b.get(j) == Some(&b'!') && matches!(b.get(j + 1), Some(b'(' | b'[' | b'{'));
    let declared = matches!(php_before(text, i), Before::Word(w) if matches!(w, "fn" | "def" | "function" | "func" | "fun"));
    if b.get(j) == Some(&b'(') || macro_call || declared || generic_call(text, j, lang) {
        Some(Kind::Function)
    } else {
        Some(Kind::Variable)
    }
}

/// `foo<T>(x)` and `foo<Map<string, number>>(x)` in TypeScript (and `foo::<T>(x)` in Rust): after the name
/// comes a balanced `<…>` of type names and then `(`.
fn generic_call(text: &str, j: usize, lang: Lang) -> bool {
    let b = text.as_bytes();
    let mut k = j;
    match lang {
        Lang::Script => {}
        Lang::Rust if b[k..].starts_with(b"::<") => k += 2,
        _ => return false,
    }
    if b.get(k) != Some(&b'<') {
        return false;
    }
    let mut depth = 0;
    while let Some(&c) = b.get(k) {
        match c {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return b.get(k + 1) == Some(&b'(');
                }
            }
            // what a type argument is made of; anything else (`a < b && c > (d)`) is no generic call
            c if c.is_ascii_alphanumeric() || matches!(c, b'_' | b',' | b' ' | b'.' | b'[' | b']' | b'|' | b'&' | b'?' | b'\'' | b'{' | b'}' | b':' | b';') => {}
            _ => return false,
        }
        k += 1;
        if k - j > 120 {
            return false;
        }
    }
    false
}

/// Where the heredoc or nowdoc that starts at `i` (`<<<`) ends: after its closing label.
fn heredoc_end(text: &str, i: usize) -> Option<usize> {
    let rest = &text[i + 3..];
    let rest_t = rest.trim_start_matches([' ', '\t']);
    let quote = rest_t.chars().next().filter(|c| matches!(c, '\'' | '"'));
    let body = &rest_t[quote.map_or(0, |_| 1)..];
    let label_len = body.bytes().take_while(|c| is_ident(*c)).count();
    if label_len == 0 || !is_ident_start(body.as_bytes()[0]) {
        return None;
    }
    let label = &body[..label_len];
    let after = &body[label_len + quote.map_or(0, |_| 1)..];
    // the opening line holds nothing else
    let first_nl = after.find('\n')?;
    if !after[..first_nl].trim().is_empty() {
        return None;
    }
    let mut at = text.len() - after.len() + first_nl + 1;
    for line in text[at..].split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(r) = t.strip_prefix(label) {
            if !r.bytes().next().is_some_and(is_ident) {
                return Some(at + (line.len() - t.len()) + label.len());
            }
        }
        at += line.len();
    }
    Some(text.len())
}

/// Whether a `/` at `i` starts a pattern: what stands before it is no operand.
fn regex_allowed(b: &[u8], i: usize) -> bool {
    let mut k = i;
    while k > 0 && b[k - 1].is_ascii_whitespace() {
        k -= 1;
    }
    let Some(&c) = k.checked_sub(1).map(|p| &b[p]) else { return true };
    if is_ident(c) {
        let end = k;
        while k > 0 && is_ident(b[k - 1]) {
            k -= 1;
        }
        return matches!(&b[k..end], b"return" | b"typeof" | b"case" | b"in" | b"of" | b"delete" | b"void" | b"throw" | b"new" | b"else" | b"do" | b"yield" | b"await" | b"instanceof");
    }
    // `<` is left out: `</div>` in JSX
    matches!(c, b'(' | b',' | b'=' | b':' | b'[' | b'!' | b'&' | b'|' | b'?' | b'{' | b'}' | b';' | b'+' | b'-' | b'*' | b'%' | b'>' | b'~' | b'^')
}

/// The end of the pattern that starts at `i`, flags included; None when the line ends first.
fn regex_end(b: &[u8], i: usize) -> Option<usize> {
    let (mut j, mut class) = (i + 1, false);
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'\n' => return None,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => {
                j += 1;
                while j < b.len() && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                return Some(j);
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Splits what the scanner took as one run where a part of it reads differently: the `@param`
/// tags of a doc comment, and the variables in a PHP string that interpolates. Done after the
/// checks, which want the runs whole.
pub fn decorate(text: &str, lang: Lang, runs: Vec<(usize, usize, Kind)>) -> Vec<(usize, usize, Kind)> {
    if lang != Lang::Php {
        return runs;
    }
    let mut out = Vec::with_capacity(runs.len());
    for (s, e, k) in runs {
        let run = &text[s..e];
        match k {
            Kind::Str if lang == Lang::Php && (run.starts_with('"') || (run.starts_with("<<<") && !run[3..].trim_start().starts_with('\''))) => split_where(text, s, e, Kind::Str, &mut out, interpolations),
            _ => out.push((s, e, k)),
        }
    }
    out
}

type Run = (usize, usize, Kind);

/// Pushes `s..e` as runs of `base`, with the parts `find` gives (ranges and kinds, in order) in their own.
fn split_where(text: &str, s: usize, e: usize, base: Kind, out: &mut Vec<(usize, usize, Kind)>, find: fn(&[u8], usize, usize) -> Vec<Run>) {
    let mut at = s;
    for (a, b, k) in find(text.as_bytes(), s, e) {
        if a > at {
            out.push((at, a, base));
        }
        out.push((a, b, k));
        at = b;
    }
    if at < e {
        out.push((at, e, base));
    }
}

/// `$name` in a PHP string (after a backslash it is only text).
fn interpolations(b: &[u8], s: usize, e: usize) -> Vec<(usize, usize, Kind)> {
    let mut out = Vec::new();
    let mut i = s;
    while i + 1 < e {
        if b[i] == b'\\' {
            i += 2;
        } else if b[i] == b'$' && is_ident_start(b[i + 1]) {
            let mut j = i + 2;
            while j < e && is_ident(b[j]) {
                j += 1;
            }
            out.push((i, j, Kind::Variable));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// The `<?php` or `<?=` that opens code at or after `from`, as (where, how long).
fn php_open_tag(text: &str, from: usize) -> Option<(usize, usize)> {
    let mut at = from;
    while let Some(p) = text[at..].find("<?") {
        let s = at + p;
        let rest = &text.as_bytes()[s + 2..];
        if rest.starts_with(b"=") {
            return Some((s, 3));
        }
        if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case(b"php") && rest.get(3).is_none_or(|c| c.is_ascii_whitespace()) {
            return Some((s, 5));
        }
        at = s + 2;
    }
    None
}

/// Keywords that steer the flow of a program; the other PHP keywords declare things.
const PHP_CONTROL: &[&str] = &[
    "as", "break", "case", "catch", "continue", "default", "do", "else", "elseif", "endfor", "endforeach", "endif", "endswitch", "endwhile", "finally", "for", "foreach", "goto", "if", "include", "include_once", "match", "new",
    "require", "require_once", "return", "switch", "throw", "try", "while", "yield",
];

/// What stands before a word, ignoring white space.
enum Before<'a> {
    /// `->` or `?->`: a property or method of an object.
    Arrow,
    /// `::`: a member of a class.
    Scope,
    /// Another word (`new`, `function`, `extends` …).
    Word(&'a str),
    Other,
}

fn php_before<'a>(text: &'a str, i: usize) -> Before<'a> {
    let b = text.as_bytes();
    let mut k = i;
    while k > 0 && b[k - 1].is_ascii_whitespace() {
        k -= 1;
    }
    match &b[k.saturating_sub(2)..k] {
        b"->" => return Before::Arrow,
        b"::" => return Before::Scope,
        _ => {}
    }
    let end = k;
    while k > 0 && is_ident(b[k - 1]) {
        k -= 1;
    }
    if k < end { Before::Word(&text[k..end]) } else { Before::Other }
}

/// `CURLOPT_TIMEOUT`, `PHP_EOL`: two or more capitals, digits and underscores.
fn is_constant_name(word: &str) -> bool {
    word.len() >= 2 && word.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') && word.bytes().any(|c| c.is_ascii_uppercase())
}

/// How a PHP word is coloured, as the run to push (it starts at `$` for `$this`), if at all.
/// Variables stay plain; keywords split into flow control and the rest; a word followed
/// by `(` is a function; after `->` only calls are coloured; capitals make a constant or,
/// with lower case among them, a class.
fn php_word(text: &str, i: usize, j: usize) -> Option<(usize, usize, Kind)> {
    let b = text.as_bytes();
    let word = &text[i..j];
    if i > 0 && b[i - 1] == b'$' {
        return Some((i - 1, j, if word == "this" { Kind::Keyword } else { Kind::Variable }));
    }
    let run = |k| Some((i, j, k));
    if i >= 2 && &b[i - 2..i] == b"#[" {
        return run(Kind::Type); // `#[Route('/x')]`: an attribute is a class
    }
    let call = b.get(j) == Some(&b'(');
    let lower = word.to_ascii_lowercase();
    let keyword = || {
        if PHP_CONTROL.contains(&lower.as_str()) {
            Some(Kind::Control)
        } else {
            Lang::Php.keywords().contains(&lower.as_str()).then_some(Kind::Keyword)
        }
    };
    match php_before(text, i) {
        Before::Arrow => return run(if call { Kind::Function } else { Kind::Variable }),
        Before::Scope => {
            return if call {
                run(Kind::Function)
            } else if lower == "class" {
                run(Kind::Keyword)
            } else if b[i].is_ascii_uppercase() {
                run(Kind::Constant)
            } else {
                None
            };
        }
        // `new Foo`, `extends Foo`: a class name (but `new static`)
        Before::Word(w) if keyword().is_none() && ["new", "extends", "implements", "instanceof", "class", "interface", "trait", "enum"].iter().any(|k| w.eq_ignore_ascii_case(k)) => return run(Kind::Type),
        // `function foo(`
        Before::Word(w) if keyword().is_none() && w.eq_ignore_ascii_case("function") => return run(Kind::Function),
        _ => {}
    }
    if let Some(k) = keyword() {
        return run(k);
    }
    if call {
        return run(Kind::Function);
    }
    if b[j..].starts_with(b"::") {
        return run(Kind::Type);
    }
    if is_constant_name(word) {
        return run(Kind::Constant);
    }
    (b[i].is_ascii_uppercase() && word.bytes().any(|c| c.is_ascii_lowercase())).then_some((i, j, Kind::Type))
}

pub(super) fn markdown_tokens(text: &str) -> Vec<(usize, usize, Kind)> {
    let mut out = Vec::new();
    let mut fenced = false;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        let t = body.trim_start();
        if t.starts_with("```") {
            out.push((pos, pos + body.len(), Kind::Str));
            fenced = !fenced;
        } else if fenced {
            out.push((pos, pos + body.len(), Kind::Str));
        } else if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
            out.push((pos, pos + body.len(), Kind::Heading));
        } else {
            // `inline code`
            let mut from = 0;
            while let Some(a) = body[from..].find('`') {
                let a = from + a;
                match body[a + 1..].find('`') {
                    Some(e) => {
                        out.push((pos + a, pos + a + e + 2, Kind::Str));
                        from = a + e + 2;
                    }
                    None => break,
                }
            }
        }
        pos += line.len();
    }
    out
}

/// Token colours of VS Code's Dark+ and Light+ themes.
pub(super) fn kind_color(kind: Kind, dark: bool) -> Color32 {
    let (d, l) = match kind {
        // a comment is not code to read: plain grey
        Kind::Comment => ((0x7d, 0x85, 0x90), (0x6e, 0x77, 0x81)),
        Kind::Str => ((0xce, 0x91, 0x78), (0xa3, 0x15, 0x15)),
        Kind::Regex => ((0xd1, 0x69, 0x69), (0x81, 0x1f, 0x3f)),
        Kind::Number => ((0xb5, 0xce, 0xa8), (0x09, 0x86, 0x58)),
        Kind::Keyword => ((0x56, 0x9c, 0xd6), (0x00, 0x00, 0xff)),
        Kind::Type => ((0x4e, 0xc9, 0xb0), (0x26, 0x7f, 0x99)),
        Kind::Heading => ((0x56, 0x9c, 0xd6), (0x80, 0x00, 0x00)),
        Kind::Control => ((0xc5, 0x86, 0xc0), (0xaf, 0x00, 0xdb)),
        Kind::Function => ((0xdc, 0xdc, 0xaa), (0x79, 0x5e, 0x26)),
        Kind::Constant => ((0x4f, 0xc1, 0xff), (0x00, 0x70, 0xc1)),
        Kind::Variable => ((0x9c, 0xdc, 0xfe), (0x00, 0x10, 0x80)),
        Kind::Html => ((0xd4, 0xd4, 0xd4), (0x33, 0x33, 0x33)),
        // VS Code's bracket pair colours: gold, orchid and sky blue; red when unmatched
        Kind::Bracket(0) => ((0xff, 0xd7, 0x00), (0x04, 0x31, 0xfa)),
        Kind::Bracket(1) => ((0xda, 0x70, 0xd6), (0x31, 0x93, 0x31)),
        Kind::Bracket(2) => ((0x17, 0x9f, 0xff), (0x7b, 0x38, 0x14)),
        Kind::Bracket(_) => ((0xff, 0x12, 0x12), (0xff, 0x12, 0x12)),
    };
    let (r, g, b) = if dark { d } else { l };
    Color32::from_rgb(r, g, b)
}

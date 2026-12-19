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
            ],
            Lang::Python => &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not",
                "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
            ],
            Lang::CLike => &[
                "break", "case", "catch", "class", "const", "continue", "default", "do", "else", "enum", "false", "final", "for", "func", "go", "if", "import", "interface", "namespace", "new", "null", "package", "private", "public",
                "return", "static", "struct", "switch", "this", "throw", "true", "try", "var", "void", "while",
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
                "use", "var", "while", "xor", "yield",
            ],
            Lang::Json | Lang::Toml | Lang::Yaml => &["true", "false", "null"],
            Lang::Shell => &["case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in", "then", "while", "export", "local", "return"],
            Lang::Markdown | Lang::Web | Lang::Plain => &[],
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
    Number,
    Keyword,
    Type,
    Heading,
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
    let starts = |i: usize, pat: &str| b[i..].starts_with(pat.as_bytes());
    while i < b.len() {
        let c = b[i];
        if let Some((open, close)) = lang.block_comment() {
            if starts(i, open) {
                let end = text[i + open.len()..].find(close).map(|e| i + open.len() + e + close.len()).unwrap_or(b.len());
                out.push((i, end, Kind::Comment));
                i = end;
                continue;
            }
        }
        if let Some(lc) = lang.line_comments().iter().find(|lc| starts(i, lc)) {
            // `//` is not a comment in a URL
            if !(*lc == "//" && i > 0 && b[i - 1] == b':') {
                let end = text[i..].find('\n').map(|e| i + e).unwrap_or(b.len());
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
                if lang == Lang::Php && i > 0 && b[i - 1] == b'$' {
                    // a variable, whatever its name
                } else if lang.keywords().contains(&word) {
                    out.push((i, j, Kind::Keyword));
                } else if c.is_ascii_uppercase() && !matches!(lang, Lang::Json | Lang::Toml | Lang::Yaml | Lang::Shell | Lang::Plain | Lang::Web) && word.bytes().any(|x| x.is_ascii_lowercase()) {
                    out.push((i, j, Kind::Type));
                }
                i = j;
            }
            _ => i += if c < 0x80 { 1 } else { text[i..].chars().next().map_or(1, char::len_utf8) },
        }
    }
    out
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
        Kind::Comment => ((0x6a, 0x99, 0x55), (0x00, 0x80, 0x00)),
        Kind::Str => ((0xce, 0x91, 0x78), (0xa3, 0x15, 0x15)),
        Kind::Number => ((0xb5, 0xce, 0xa8), (0x09, 0x86, 0x58)),
        Kind::Keyword => ((0x56, 0x9c, 0xd6), (0x00, 0x00, 0xff)),
        Kind::Type => ((0x4e, 0xc9, 0xb0), (0x26, 0x7f, 0x99)),
        Kind::Heading => ((0x56, 0x9c, 0xd6), (0x80, 0x00, 0x00)),
    };
    let (r, g, b) = if dark { d } else { l };
    Color32::from_rgb(r, g, b)
}

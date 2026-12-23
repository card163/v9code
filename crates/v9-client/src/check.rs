//! A light syntax check for code mode: unbalanced or mismatched brackets, unterminated strings
//! and comments, a missing `:` in Python, and JSON that does not parse. It reads the text the way
//! the colouring does, so brackets inside strings and comments are never counted. It is a
//! first line of defence, not a compiler: it never reports what it cannot be sure of.

use crate::code::{Kind, Lang};
use crate::i18n::trf;

#[derive(Debug, Clone, PartialEq)]
pub struct Diag {
    /// Character offsets of the underlined text.
    pub start: usize,
    pub end: usize,
    /// 1-based position of `start`.
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

const MAX_DIAGS: usize = 50;

/// The problems found in `text`, in text order.
pub fn check(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Vec<Diag> {
    let mut found: Vec<(usize, usize, String)> = Vec::new(); // byte start, byte end, message
    match lang {
        Lang::Json => json(text, &mut found),
        Lang::Rust | Lang::Script | Lang::Python | Lang::CLike | Lang::Java | Lang::Php => {
            unterminated(text, lang, runs, &mut found);
            let masked = mask(text, runs);
            brackets(&masked, &mut found);
            if lang == Lang::Python {
                colons(&masked, &mut found);
            }
        }
        _ => {}
    }
    found.sort_by_key(|f| f.0);
    found.truncate(MAX_DIAGS);
    found.into_iter().map(|(s, e, msg)| locate(text, s, e, msg)).collect()
}

fn locate(text: &str, s: usize, e: usize, msg: String) -> Diag {
    let s = s.min(text.len());
    let e = e.clamp(s, text.len());
    let before = &text[..s];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    let start = before.chars().count();
    Diag { start, end: start + text[s..e].chars().count().max(1), line, col, msg }
}

/// The text with strings and comments blanked out (same byte offsets, newlines kept).
fn mask(text: &str, runs: &[(usize, usize, Kind)]) -> Vec<u8> {
    let mut b = text.as_bytes().to_vec();
    for &(s, e, k) in runs {
        if matches!(k, Kind::Str | Kind::Regex | Kind::Comment | Kind::Html) {
            for x in &mut b[s..e.min(text.len())] {
                if *x != b'\n' {
                    *x = b' ';
                }
            }
        }
    }
    b
}

fn unterminated(text: &str, lang: Lang, runs: &[(usize, usize, Kind)], out: &mut Vec<(usize, usize, String)>) {
    let java_blocks = text.contains("\"\"\"");
    for &(s, e, k) in runs {
        let run = &text[s..e];
        match k {
            Kind::Comment => {
                if let Some((open, close)) = lang_block(lang) {
                    if run.starts_with(open) && !(run.len() >= open.len() + close.len() && run.ends_with(close)) {
                        out.push((s, s + open.len(), trf("Unterminated comment", &[])));
                    }
                }
            }
            Kind::Str => {
                let q = run.as_bytes()[0];
                let triple = (lang == Lang::Python && (run.starts_with("\"\"\"") || run.starts_with("'''"))) || (lang == Lang::Java && run.starts_with("\"\"\""));
                let closed = if triple { run.len() >= 6 && run.ends_with(&run[..3]) } else { run.len() >= 2 && run.as_bytes()[run.len() - 1] == q && run.bytes().rev().skip(1).take_while(|b| *b == b'\\').count() % 2 == 0 };
                // strings that may run over several lines are only checked where they cannot
                let checked = triple || match lang {
                    Lang::Script => q == b'"',
                    Lang::Python => true,
                    Lang::Java => q == b'"' && !java_blocks,
                    _ => false,
                };
                if checked && !closed {
                    out.push((s, s + 1, trf("Unterminated string", &[])));
                }
            }
            _ => {}
        }
    }
}

fn lang_block(lang: Lang) -> Option<(&'static str, &'static str)> {
    match lang {
        Lang::Rust | Lang::Script | Lang::CLike | Lang::Java | Lang::Php => Some(("/*", "*/")),
        _ => None,
    }
}

fn brackets(masked: &[u8], out: &mut Vec<(usize, usize, String)>) {
    let line_of = |at: usize| masked[..at].iter().filter(|b| **b == b'\n').count() + 1;
    let mut stack: Vec<(u8, usize)> = Vec::new();
    for (i, &c) in masked.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => stack.push((c, i)),
            b')' | b']' | b'}' => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match stack.last() {
                    Some(&(o, _)) if o == want => {
                        stack.pop();
                    }
                    Some(&(o, at)) => {
                        out.push((i, i + 1, trf("{} does not match {} on line {}", &[&(c as char).to_string(), &(o as char).to_string(), &line_of(at).to_string()])));
                        // drop the opener the closer most likely belongs to, so one slip is one report
                        if let Some(p) = stack.iter().rposition(|(o, _)| *o == want) {
                            stack.truncate(p);
                        }
                    }
                    None => out.push((i, i + 1, trf("Unexpected {}", &[&(c as char).to_string()]))),
                }
            }
            _ => {}
        }
        if out.len() >= MAX_DIAGS {
            return;
        }
    }
    for (o, at) in stack {
        out.push((at, at + 1, trf("Unclosed {}", &[&(o as char).to_string()])));
    }
}

fn colons(masked: &[u8], out: &mut Vec<(usize, usize, String)>) {
    const HEADS: [&str; 11] = ["if", "elif", "else", "for", "while", "def", "class", "try", "except", "finally", "with"];
    let mut depth: i32 = 0;
    let mut pos = 0;
    let mut continued = false;
    for line in masked.split(|b| *b == b'\n') {
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim();
        let word: String = trimmed.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let starts_statement = depth == 0 && !continued;
        let mut d = depth;
        for &c in line {
            match c {
                b'(' | b'[' | b'{' => d += 1,
                b')' | b']' | b'}' => d -= 1,
                _ => {}
            }
        }
        let ends_continued = trimmed.ends_with('\\');
        if starts_statement && HEADS.contains(&word.as_str()) && d == 0 && !ends_continued && !trimmed.contains(':') {
            let end = pos + text.trim_end().len();
            out.push((end.saturating_sub(1), end, trf("Expected ':'", &[])));
        }
        depth = d.max(0);
        continued = ends_continued;
        pos += line.len() + 1;
    }
}

fn json(text: &str, out: &mut Vec<(usize, usize, String)>) {
    if text.trim().is_empty() || text.lines().any(|l| l.trim_start().starts_with("//") || l.trim_start().starts_with("/*")) {
        return; // empty, or JSON with comments
    }
    if let Err(e) = serde_json::from_str::<serde_json::Value>(text) {
        let (line, col) = (e.line().max(1), e.column().max(1));
        let line_start: usize = text.split_inclusive('\n').take(line - 1).map(str::len).sum();
        // serde_json columns count bytes. Underline the complete UTF-8 character.
        let at = text.floor_char_boundary((line_start + col - 1).min(text.len() - 1));
        let msg = e.to_string();
        let msg = msg.split(" at line ").next().unwrap_or(&msg).to_string();
        out.push((at, text.ceil_char_boundary(at + 1), msg));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::tokens;

    fn run(text: &str, lang: Lang) -> Vec<Diag> {
        check(text, lang, &tokens(text, lang))
    }

    fn msgs(text: &str, lang: Lang) -> Vec<String> {
        run(text, lang).into_iter().map(|d| d.msg).collect()
    }

    #[test]
    fn clean_code_has_no_problems() {
        assert!(run("fn main() { let v = vec![1, (2)]; println!(\"{ ( [\"); } // ) }", Lang::Rust).is_empty());
        assert!(run("class A { void f() { String s = \"}\"; /* ) */ } }", Lang::Java).is_empty());
        assert!(run("<?php\nfunction f($a) { return [$a, '(']; }\n", Lang::Php).is_empty());
        assert!(run("def f(a):\n    if a:\n        return [1,\n                2]\n    else:\n        pass\n", Lang::Python).is_empty());
    }

    #[test]
    fn unclosed_unexpected_and_mismatched_brackets() {
        let d = run("fn a() {\n    f(1;\n}\n", Lang::Rust);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].msg.contains("does not match") && d[0].msg.contains("line 2"), "{d:?}");
        assert_eq!((d[0].line, d[0].col), (3, 1));
        let d = run("int f() {\n  return 1;\n", Lang::Java);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].line, d[0].col, d[0].msg.as_str()), (1, 9, "Unclosed {"));
        let d = run("x = 1)\n", Lang::Python);
        assert_eq!(d[0].msg, "Unexpected )");
        assert_eq!((d[0].start, d[0].end), (5, 6));
    }

    #[test]
    fn unterminated_comments_and_strings() {
        assert_eq!(msgs("/* never closed\nint a;", Lang::Java), vec!["Unterminated comment"]);
        assert_eq!(msgs("let a = \"open;\nlet b = 1;", Lang::Script), vec!["Unterminated string"]);
        assert_eq!(msgs("s = 'abc\nt = 1\n", Lang::Python), vec!["Unterminated string"]);
        assert_eq!(msgs("s = \"\"\"abc\nt = 1\n", Lang::Python), vec!["Unterminated string"]);
        // a trailing escaped quote does not close the string
        assert_eq!(msgs("a = \"x\\\"\nb = 1", Lang::Script), vec!["Unterminated string"]);
        // strings that may span lines are left alone
        assert!(run("let s = \"a\nb {\";\n", Lang::Rust).is_empty());
        assert!(run("$s = \"a\nb {\";\n", Lang::Php).is_empty());
        assert!(run("String s = \"\"\"\n  { text\n  \"\"\";\n", Lang::Java).is_empty());
    }

    #[test]
    fn python_header_without_a_colon() {
        let d = run("def f(a)\n    return a\nif a:\n    pass\nwhile x\n    pass\n", Lang::Python);
        assert_eq!(d.iter().map(|d| d.line).collect::<Vec<_>>(), vec![1, 5]);
        assert_eq!(d[0].msg, "Expected ':'");
        // dictionaries, lambdas and expressions are not headers
        assert!(run("x = {1: 2}\ny = 1 if x else 2\nz = lambda a: a\n", Lang::Python).is_empty());
        // a header continued over lines is fine
        assert!(run("if (a and\n        b):\n    pass\n", Lang::Python).is_empty());
    }

    #[test]
    fn json_that_does_not_parse() {
        let d = run(r#"{"中文":新}"#, Lang::Json);
        assert_eq!((d[0].start, d[0].end), (6, 7));
        assert!(run("{\"a\": [1, 2]}", Lang::Json).is_empty());
        let d = run("{\n  \"a\": 1,\n  \"b\": \n}", Lang::Json);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].line, 4);
        let d = run("{\"a\": 1,}", Lang::Json);
        assert_eq!(d.len(), 1);
        assert!(run("", Lang::Json).is_empty());
        assert!(run("// c\n{\"a\": 1,}", Lang::Json).is_empty(), "JSON with comments is not checked");
    }

    #[test]
    fn positions_count_characters_not_bytes() {
        let d = run("let 名字 = (1;\n", Lang::Rust);
        assert!(!d.is_empty());
        let open = d.iter().find(|d| d.msg.contains("Unclosed")).unwrap();
        assert_eq!((open.line, open.col, open.start), (1, 10, 9));
    }

    #[test]
    fn other_languages_are_not_checked() {
        assert!(run("{ ( [", Lang::Markdown).is_empty());
        assert!(run("{ ( [", Lang::Plain).is_empty());
        assert!(run("<div", Lang::Web).is_empty());
    }
}

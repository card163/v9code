//! Splits an agent's reply into blocks the two phone apps draw alike. Inline marks (bold, italic, code, links)
//! stay in the text; each app styles them. Unfinished input (a streaming reply) is fine: an open code fence
//! runs to the end.

use serde_json::{json, Value};

fn cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect()
}
fn rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3 && ["-", "*", "_"].iter().any(|m| t.chars().all(|c| c == m.chars().next().unwrap() || c == ' ') && t.matches(m).count() >= 3)
}
fn list_item(line: &str) -> Option<(usize, String, String)> {
    let body = line.trim_start();
    let depth = (line.len() - body.len()) / 2;
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)) {
        return Some((depth, "•".into(), rest.trim().into()));
    }
    let digits = body.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=9).contains(&digits) {
        let after = &body[digits..];
        if let Some(rest) = after.strip_prefix(". ").or_else(|| after.strip_prefix(") ")) {
            return Some((depth, format!("{}.", &body[..digits]), rest.trim().into()));
        }
    }
    None
}

/// A line that is only a picture, `![alt](source)`: its key for the apps (`file:/abs/path` on the computer,
/// `url:https://..` on the web), when the source is one of those.
fn image_line(t: &str) -> Option<(String, String)> {
    let rest = t.trim().strip_prefix("![")?;
    let (alt, after) = rest.split_once("](")?;
    let src = after.strip_suffix(')')?.trim();
    let key = if src.starts_with("https://") {
        format!("url:{src}")
    } else if src.starts_with('/') {
        format!("file:{src}")
    } else if let Some(p) = src.strip_prefix("file://") {
        format!("file:{p}")
    } else {
        return None;
    };
    Some((alt.to_string(), key))
}

/// The files of the computer a reply names, as `[name](/abs/path)` or a path in `code`, each once: what the phone
/// offers to open. A picture shown with `![..](..)` is a picture, not a file.
pub fn files(text: &str) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut add = |name: &str, path: &str| {
        let path = path.trim().strip_prefix("file://").unwrap_or(path.trim());
        let base = path.rsplit('/').next().unwrap_or("");
        if !path.starts_with('/') || path.starts_with("//") || path.len() > 600 || !base.contains('.') || base.starts_with('.') || path.contains(char::is_whitespace) {
            return;
        }
        if out.len() < 8 && !out.iter().any(|f| f["path"] == path) {
            let name = if name.trim().is_empty() || name.contains('/') { base } else { name.trim() };
            out.push(json!({"name":name,"path":path}));
        }
    };
    // links: `[label](/path)` that are not `![..](..)`
    let b = text.as_bytes();
    let mut i = 0;
    while let Some(at) = text[i..].find("](") {
        let close = i + at;
        let open = text[..close].rfind('[');
        let end = text[close + 2..].find(')').map(|e| close + 2 + e);
        if let (Some(open), Some(end)) = (open, end) {
            let line_start = text[..open].rfind('\n').map_or(0, |n| n + 1);
            if open >= line_start && !text[open..close].contains('\n') && !(open > 0 && b[open - 1] == b'!') {
                add(&text[open + 1..close], &text[close + 2..end]);
            }
        }
        i = close + 2;
    }
    // paths written as `code`
    for (n, part) in text.split('`').enumerate() {
        if n % 2 == 1 {
            add("", part);
        }
    }
    Value::Array(out)
}

pub fn blocks(text: &str) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    let mut para: Vec<&str> = Vec::new();
    macro_rules! flush {
        () => {
            if !para.is_empty() {
                out.push(json!({"k":"p","t":para.join("\n")}));
                para.clear();
            }
        };
    }
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            flush!();
            let fence = &t[..3];
            let lang = t[3..].trim().to_string();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with(fence) {
                code.push(lines[i]);
                i += 1;
            }
            out.push(json!({"k":"code","lang":lang,"t":code.join("\n")}));
        } else if t.is_empty() {
            flush!();
        } else if let Some(h) = t.strip_prefix('#').filter(|_| t.starts_with('#')) {
            let level = 1 + h.chars().take_while(|c| *c == '#').count();
            let rest = h.trim_start_matches('#');
            if level <= 6 && rest.starts_with(' ') {
                flush!();
                out.push(json!({"k":"h","l":level,"t":rest.trim().trim_end_matches('#').trim()}));
            } else {
                para.push(line);
            }
        } else if rule(t) {
            flush!();
            out.push(json!({"k":"hr"}));
        } else if let Some((alt, src)) = image_line(t) {
            flush!();
            out.push(json!({"k":"img","alt":alt,"key":src}));
        } else if t.starts_with('>') {
            flush!();
            let mut quote = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                quote.push(lines[i].trim_start().trim_start_matches('>').trim_start());
                i += 1;
            }
            i -= 1;
            out.push(json!({"k":"quote","t":quote.join("\n")}));
        } else if t.starts_with('|') {
            flush!();
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('|') {
                let c = cells(lines[i]);
                if !c.iter().all(|x| !x.is_empty() && x.chars().all(|ch| matches!(ch, '-' | ':' | ' '))) {
                    rows.push(c);
                }
                i += 1;
            }
            i -= 1;
            out.push(json!({"k":"table","rows":rows}));
        } else if let Some((depth, marker, rest)) = list_item(line) {
            flush!();
            out.push(json!({"k":"li","d":depth.min(4),"m":marker,"t":rest}));
        } else {
            para.push(line);
        }
        i += 1;
    }
    flush!();
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_lists_code_and_tables() {
        let b = blocks("## 标题\n正文 **粗**\n\n- 一\n  - 二\n1. 三\n\n```rust\nfn a() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n> 引用\n---");
        let kinds: Vec<&str> = b.as_array().unwrap().iter().map(|x| x["k"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["h", "p", "li", "li", "li", "code", "table", "quote", "hr"]);
        assert_eq!(b[0]["l"], 2);
        assert_eq!(b[3]["d"], 1);
        assert_eq!(b[4]["m"], "1.");
        assert_eq!(b[5]["t"], "fn a() {}");
        assert_eq!(b[6]["rows"], json!([["a", "b"], ["1", "2"]]));
    }

    #[test]
    fn files_are_found_in_links_and_code_but_pictures_and_urls_are_not() {
        let f = files("报告在 [月报](/Users/a/out/report.pdf)，脚本 `/Users/a/run.sh`，\n图 ![图](/tmp/a.png)，网页 [官网](https://x.com/a.pdf)，[相对](a.pdf)，重复 [again](/Users/a/out/report.pdf)");
        let paths: Vec<&str> = f.as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["/Users/a/out/report.pdf", "/Users/a/run.sh"]);
        assert_eq!(f[0]["name"], "月报");
        assert_eq!(f[1]["name"], "run.sh");
    }

    #[test]
    fn a_picture_on_its_own_line_is_a_block() {
        let b = blocks("看这张：\n\n![测试图](/tmp/v9img/test.png)\n![网络](https://example.com/a.png)\n![相对](a.png)");
        assert_eq!(b[1]["k"], "img");
        assert_eq!(b[1]["key"], "file:/tmp/v9img/test.png");
        assert_eq!(b[1]["alt"], "测试图");
        assert_eq!(b[2]["key"], "url:https://example.com/a.png");
        // a relative path cannot be fetched: it stays text
        assert_eq!(b[3]["k"], "p");
    }

    #[test]
    fn open_fence_runs_to_the_end_and_hash_without_space_is_text() {
        let b = blocks("#标签\n```\nlet x = 1;");
        assert_eq!(b[0]["k"], "p");
        assert_eq!(b[1]["k"], "code");
        assert_eq!(b[1]["t"], "let x = 1;");
    }
}

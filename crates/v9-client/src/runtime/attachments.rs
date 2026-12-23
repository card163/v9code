//! Files attached to a message. The window puts one line `MARK<path>` per file into the prompt; here, where
//! the connection is, each is sent to the agent's computer (`v9/upload_file`) and replaced by where it
//! landed. A proxy that cannot take it (an older one, a file over the limit) gets the text instead.

use super::*;

/// Starts a line of the prompt that names an attached file.
pub const MARK: &str = "\u{1}file:";

/// The largest file sent as it is; the proxy takes the same.
const MAX_UPLOAD: u64 = 10 << 20;

pub fn mark(path: &std::path::Path) -> String {
    format!("{MARK}{}", path.display())
}

/// The text of the prompt with each file line turned into what the agent can use.
pub(super) async fn resolve(client: &AcpClient, text: String) -> String {
    // a piece of code from the editor is a fenced block for the agent
    let text = if text.contains(CODE) { expand_code(&text) } else { text };
    if !text.contains(MARK) {
        return text;
    }
    let mut out = Vec::new();
    for line in text.lines() {
        match line.strip_prefix(MARK) {
            Some(path) => out.push(describe(client, std::path::Path::new(path)).await),
            None => out.push(line.to_string()),
        }
    }
    out.join("\n")
}

/// Starts a piece of code from the editor in a prompt: `CODE<first>-<last>\t<language>\t<name shown>\t<path>`, then the
/// code, then `CODE_END`. The window shows it as a chip; the agent gets a fenced block (see [`expand_code`]).
pub const CODE: &str = "\u{2}code:";
pub const CODE_END: &str = "\u{2}/code";

/// A piece of a file the user put in a message.
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    /// The path as the agent should read it (from the project folder when it is in one), and the full path.
    pub shown: String,
    pub path: String,
    pub first: usize,
    pub last: usize,
    /// The language as the editor names it ("Rust").
    pub lang: String,
    pub code: String,
}

impl Snippet {
    /// `29-31`, or `29` for one line.
    pub fn lines(&self) -> String {
        if self.first == self.last { self.first.to_string() } else { format!("{}-{}", self.first, self.last) }
    }

    /// The lines of the prompt that carry it.
    pub fn mark(&self) -> String {
        format!("{CODE}{}-{}\t{}\t{}\t{}\n{}\n{CODE_END}", self.first, self.last, self.lang, self.shown, self.path, self.code.trim_end_matches('\n'))
    }

    /// Where it is, and the code in a fence.
    pub fn fenced(&self) -> String {
        let lang = if self.lang.eq_ignore_ascii_case("plain text") || self.lang.eq_ignore_ascii_case("text") { String::new() } else { self.lang.to_lowercase() };
        format!("{}:{}\n```{lang}\n{}\n```", self.shown, self.lines(), self.code.trim_end_matches('\n'))
    }
}

/// What a text is made of: the pieces of code in it, and the lines that are not part of one.
fn split_code(text: &str) -> (Vec<Snippet>, Vec<&str>) {
    let (mut pieces, mut rest) = (Vec::new(), Vec::new());
    let mut open: Option<Snippet> = None;
    for line in text.lines() {
        if let Some(s) = open.as_mut() {
            if line == CODE_END {
                let mut done = open.take().unwrap();
                done.code = done.code.trim_end_matches('\n').to_string();
                pieces.push(done);
            } else {
                s.code.push_str(line);
                s.code.push('\n');
            }
        } else if let Some(head) = line.strip_prefix(CODE) {
            let mut f = head.splitn(4, '\t');
            let (range, lang, shown, path) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""));
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            open = Some(Snippet { shown: shown.into(), path: path.into(), first: a.parse().unwrap_or(1), last: b.parse().unwrap_or(1), lang: lang.into(), code: String::new() });
        } else {
            rest.push(line);
        }
    }
    (pieces, rest)
}

/// The pieces of code a message holds, in order.
pub fn snippets(text: &str) -> Vec<Snippet> {
    if text.contains(CODE) { split_code(text).0 } else { Vec::new() }
}

/// The text with each piece of code as a fenced block, for the agent and for copying.
pub fn expand_code(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut open: Option<Snippet> = None;
    for line in text.lines() {
        if open.is_some() {
            if line == CODE_END {
                out.push(open.take().unwrap().fenced());
            } else if let Some(s) = open.as_mut() {
                s.code.push_str(line);
                s.code.push('\n');
            }
        } else if line.starts_with(CODE) {
            open = split_code(&format!("{line}\n{CODE_END}")).0.into_iter().next();
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

/// Removes the file lines and the pieces of code, for places that show the words of the prompt.
pub fn strip(text: &str) -> String {
    let rest = if text.contains(CODE) { split_code(text).1.join("\n") } else { text.to_string() };
    rest.lines().filter(|l| !l.starts_with(MARK)).collect::<Vec<_>>().join("\n")
}

/// The files a message names, in order.
pub fn files(text: &str) -> Vec<std::path::PathBuf> {
    text.lines().filter_map(|l| l.strip_prefix(MARK)).map(std::path::PathBuf::from).collect()
}

/// The text as plain words (copying, titles, exports): each file line is just the file's name.
pub fn display(text: &str) -> String {
    let text = if text.contains(CODE) { expand_code(text) } else { text.to_string() };
    text.lines()
        .map(|l| match l.strip_prefix(MARK) {
            Some(p) => std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn describe(client: &AcpClient, path: &std::path::Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match upload(client, path, &name).await {
        Ok(r) => {
            let mut s = format!("[Attached file: {name}]\nSaved on this machine at: {}", r["path"].as_str().unwrap_or(""));
            if let Some(t) = r["text_path"].as_str() {
                s.push_str(&format!("\nPlain-text copy (read this one): {t}"));
            }
            s
        }
        Err(_) => match crate::doctext::kind(path).map(|k| (k, crate::doctext::extract(path))) {
            Some((kind, Ok(body))) => crate::doctext::block(&name, kind, &body),
            Some((_, Err(e))) => format!("[Attached file: {name} could not be read: {e}]"),
            None => format!("[Attached file: {name}]"),
        },
    }
}

async fn upload(client: &AcpClient, path: &std::path::Path, name: &str) -> Result<Value, String> {
    let meta = tokio::fs::metadata(path).await.map_err(|e| e.to_string())?;
    if meta.len() > MAX_UPLOAD {
        return Err("too large to send".into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|e| e.to_string())?;
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    client.request("v9/upload_file", json!({"name": name, "data": data})).await.map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_lines_show_as_names_and_never_reach_a_title() {
        let text = format!("look\n{}\n{}", mark(std::path::Path::new("/a/b/x.xlsx")), mark(std::path::Path::new("/c/y.docx")));
        assert_eq!(display(&text), "look\nx.xlsx\ny.docx");
        assert_eq!(files(&text), vec![std::path::PathBuf::from("/a/b/x.xlsx"), std::path::PathBuf::from("/c/y.docx")]);
        assert_eq!(strip(&text), "look");
    }
}

#[cfg(test)]
mod snippet_tests {
    use super::*;

    fn snippet(first: usize, last: usize) -> Snippet {
        Snippet { shown: "src/a.rs".into(), path: "/w/src/a.rs".into(), first, last, lang: "Rust".into(), code: "fn a() {\n    1\n}\n".into() }
    }

    #[test]
    fn a_piece_of_code_travels_as_marked_lines_and_comes_out_as_each_place_needs_it() {
        let text = format!("{}\n{}\nwhat is it?\n{}a.docx", snippet(3, 5).mark(), snippet(9, 9).mark(), MARK);
        let got = snippets(&text);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], Snippet { code: "fn a() {\n    1\n}".into(), ..snippet(3, 5) });
        assert_eq!((got[1].first, got[1].last, got[1].lines().as_str()), (9, 9, "9"));
        assert_eq!(snippet(3, 5).lines(), "3-5");
        // the window's words: no code, no marks
        assert_eq!(strip(&text), "what is it?");
        // the agent and the clipboard: fenced blocks with where they are
        assert_eq!(expand_code(&text), "src/a.rs:3-5\n```rust\nfn a() {\n    1\n}\n```\nsrc/a.rs:9\n```rust\nfn a() {\n    1\n}\n```\nwhat is it?\n\u{1}file:a.docx");
        assert!(display(&text).starts_with("src/a.rs:3-5\n```rust") && display(&text).ends_with("a.docx"));
        // a message without pieces is as it was
        assert!(snippets("just words\n```rust\nlet a = 1;\n```").is_empty());
        assert_eq!(strip("just words"), "just words");
        // code that has blank lines, and a piece that was never closed, lose nothing else
        let blank = Snippet { code: "a\n\nb".into(), ..snippet(1, 3) };
        assert_eq!(snippets(&blank.mark())[0].code, "a\n\nb");
        assert_eq!(strip(&format!("hello\n{CODE}1-1\tRust\tx\t/x\nopen")), "hello");
    }

    #[test]
    fn plain_text_has_no_language_in_its_fence() {
        let s = Snippet { lang: "Plain text".into(), ..snippet(1, 1) };
        assert!(s.fenced().contains("\n```\n"));
    }
}

//! Code mode: a file explorer for a project folder on this computer and a tabbed text editor
//! with line numbers and syntax colours.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::edit::{self, Edit, Sel};
use eframe::egui::{self, text::{CCursor, CCursorRange, LayoutJob}, Color32, Key, Margin, Modifiers, RichText, TextFormat};

use crate::i18n::{tr, trf};
use crate::icons::{self, Icon};
use crate::theme::Palette;

#[derive(Clone, Copy, PartialEq)]
enum MarkdownMode { Preview, Inline, Source }

/// Files above this size are not opened (the editor holds the whole text).
pub const MAX_FILE: u64 = 2 << 20;
/// Files above this many bytes open without colours.
const MAX_HIGHLIGHT: usize = 400_000;

// ---------------------------------------------------------------- files

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

fn copy_recursive(src: &Path, dest: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dest).map(|_| ())
    }
}

/// Hands a path to the system: opens it with its default app, or shows it in the file manager.
pub fn open_external(path: &Path, reveal: bool) {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = std::process::Command::new("open");
        if reveal {
            cmd.arg("-R");
        }
        cmd.arg(path);
    } else if cfg!(target_os = "windows") {
        if reveal {
            cmd = std::process::Command::new("explorer");
            cmd.arg(format!("/select,{}", path.display()));
        } else {
            cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "start", ""]).arg(path);
        }
    } else {
        cmd = std::process::Command::new("xdg-open");
        cmd.arg(if reveal { path.parent().unwrap_or(path) } else { path });
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let _ = cmd.spawn();
}

/// The Seti glyph for a file: its character in the bundled icon font and its colour, found the
/// way VS Code does: by exact file name, then by the longest dotted suffix (`d.ts` before `ts`).
fn seti_icon(name: &str, dark: bool) -> (char, egui::Color32) {
    use crate::seti_map::{BY_EXT, BY_NAME, DEFAULT};
    let lower = name.to_lowercase();
    let find = |table: &'static [(&'static str, char, u32, u32)], key: &str| table.binary_search_by(|e| e.0.cmp(key)).ok().map(|i| (table[i].1, table[i].2, table[i].3));
    let hit = find(BY_NAME, &lower).or_else(|| {
        lower.match_indices('.').find_map(|(i, _)| find(BY_EXT, &lower[i + 1..]))
    });
    let (ch, dk, lt) = hit.unwrap_or(DEFAULT);
    let rgb = if dark { dk } else { lt };
    (ch, egui::Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

/// Paints the icon for a file of this name, centred on `c`, with the glyph VS Code's Seti theme
/// uses for that kind of file.
pub(crate) fn paint_file_icon(painter: &egui::Painter, name: &str, c: egui::Pos2, p: &Palette) {
    paint_file_icon_sized(painter, name, c, p, 16.0);
}

pub(crate) fn paint_file_icon_sized(painter: &egui::Painter, name: &str, c: egui::Pos2, p: &Palette, size: f32) {
    let (ch, color) = seti_icon(name, p.bg.r() < 128);
    painter.text(c, egui::Align2::CENTER_CENTER, ch, egui::FontId::new(size, egui::FontFamily::Name(SETI_FONT.into())), color);
}

/// Name of the font family that holds the Seti file icons.
pub const SETI_FONT: &str = "seti";

/// The entries of a folder: folders first, then files, each sorted by name without regard to case.
/// `.git` and `.DS_Store` are left out.
pub fn list_dir(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = read
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".DS_Store" {
                return None;
            }
            let path = e.path();
            let dir = path.is_dir();
            Some(Entry { name, path, dir })
        })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// A file open in a tab.
pub struct OpenFile {
    pub path: PathBuf,
    pub text: String,
    /// What is on disk, to tell whether the tab has unsaved changes.
    pub saved: String,
    pub lang: Lang,
    tokens: Vec<(usize, usize, Kind)>,
    blocks: Vec<Block>,
    pub diags: Vec<crate::check::Diag>,
    tokens_of: (usize, u64),
    markdown_mode: MarkdownMode,
    line_bytes: Vec<usize>,
    max_columns: usize,
    editor_active: bool,
    pending: Option<((usize, u64), std::sync::mpsc::Receiver<Analysis>)>,
}

struct Analysis {
    runs: Vec<(usize, usize, Kind)>,
    blocks: Vec<Block>,
    diags: Vec<crate::check::Diag>,
}

fn analyze(text: &str, lang: Lang) -> Analysis {
    let (runs, diags) = if text.len() <= MAX_HIGHLIGHT {
        let runs = tokens(text, lang);
        let diags = crate::check::check(text, lang, &runs);
        (runs, diags)
    } else {
        (Vec::new(), Vec::new())
    };
    let blocks = minimap_blocks(text, &runs);
    Analysis { runs, blocks, diags }
}

/// One word of the text as the minimap draws it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub line: u32,
    pub col: u32,
    pub len: u32,
    pub kind: Option<Kind>,
}

/// The words of `text` with the colour each one has, for the minimap. At most `MAX_BLOCKS`.
pub fn minimap_blocks(text: &str, runs: &[(usize, usize, Kind)]) -> Vec<Block> {
    const MAX_BLOCKS: usize = 150_000;
    let mut out = Vec::new();
    let mut at = 0; // index into runs
    let mut line_start = 0; // byte offset
    for (n, line) in text.split('\n').enumerate() {
        let mut col = 0u32;
        let mut word: Option<(u32, usize, u32)> = None; // (start col, start byte, len)
        let flush = |w: &mut Option<(u32, usize, u32)>, out: &mut Vec<Block>, at: &mut usize| {
            if let Some((c, b, len)) = w.take() {
                while *at < runs.len() && runs[*at].1 <= b {
                    *at += 1;
                }
                let kind = runs.get(*at).filter(|r| r.0 <= b && b < r.1).map(|r| r.2);
                out.push(Block { line: n as u32, col: c, len, kind });
            }
        };
        for (b, ch) in line.char_indices() {
            if ch.is_whitespace() {
                flush(&mut word, &mut out, &mut at);
                col += if ch == '\t' { 4 } else { 1 };
            } else {
                match &mut word {
                    Some(w) => w.2 += 1,
                    None => word = Some((col, line_start + b, 1)),
                }
                col += 1;
            }
            if col > 140 {
                break;
            }
        }
        flush(&mut word, &mut out, &mut at);
        line_start += line.len() + 1;
        if out.len() >= MAX_BLOCKS {
            break;
        }
    }
    out
}

impl OpenFile {
    pub fn load(path: &Path) -> Result<OpenFile, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
        if meta.len() > MAX_FILE {
            return Err(format!("{name}: larger than {} MB", MAX_FILE >> 20));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{name}: not a UTF-8 text file"))?;
        Ok(OpenFile { pending: None, line_bytes: Vec::new(), max_columns: 0, editor_active: false, markdown_mode: MarkdownMode::Preview, path: path.to_path_buf(), lang: Lang::of(path), saved: text.clone(), text, tokens: Vec::new(), blocks: Vec::new(), diags: Vec::new(), tokens_of: (usize::MAX, 0) })
    }

    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    pub fn save(&mut self) -> Result<(), String> {
        std::fs::write(&self.path, &self.text).map_err(|e| e.to_string())?;
        self.saved = self.text.clone();
        Ok(())
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    // Build line offsets and syntax data once per revision, shared by the gutter,
    // visible source, minimap and diagnostics.
    fn refresh(&mut self, ctx: &egui::Context) {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.text.hash(&mut h);
        let key = (self.text.len(), h.finish());
        if self.tokens_of != key {
            self.line_bytes.clear();
            self.max_columns = 0;
            let mut offset = 0;
            for line in self.text.split('\n') {
                self.line_bytes.push(offset);
                self.max_columns = self.max_columns.max(line.len() + 3 * line.matches('\t').count());
                offset += line.len() + 1;
            }
            self.tokens_of = key;
            self.diags.clear();
        } else if self.pending.is_none() {
            return;
        }
        // One scan at a time per tab. If typing overtakes it, skip intermediate
        // revisions and immediately schedule the most recent buffer.
        if let Some((revision, rx)) = &self.pending {
            match rx.try_recv() {
                Ok(result) if *revision == key => {
                    self.pending = None;
                    self.tokens = result.runs;
                    self.blocks = result.blocks;
                    self.diags = result.diags;
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                _ => self.pending = None,
            }
        }
        if self.text.len() > 16_384 && self.lang != Lang::Markdown {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let text = self.text.clone();
            let lang = self.lang;
            let repaint = ctx.clone();
            if std::thread::Builder::new().name("source-analysis".into()).spawn(move || {
                if tx.send(analyze(&text, lang)).is_ok() {
                    repaint.request_repaint();
                }
            }).is_ok() {
                self.pending = Some((key, rx));
                // Colour the first screen while the whole-file scan runs.
                let end = self.line_bytes.get(96).copied().unwrap_or(self.text.len());
                if self.tokens.is_empty() && end <= 16_384 && self.text.len() <= MAX_HIGHLIGHT {
                    self.tokens = tokens(&self.text[..end], self.lang);
                }
                return;
            }
        }
        let analysis = analyze(&self.text, self.lang);
        self.tokens = analysis.runs;
        self.blocks = analysis.blocks;
        self.diags = analysis.diags;
    }
}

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

    fn line_comments(self) -> &'static [&'static str] {
        match self {
            Lang::Rust | Lang::Script | Lang::CLike | Lang::Java => &["//"],
            Lang::Php => &["//", "#"],
            Lang::Python | Lang::Toml | Lang::Yaml | Lang::Shell => &["#"],
            _ => &[],
        }
    }

    fn block_comment(self) -> Option<(&'static str, &'static str)> {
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

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident(b: u8) -> bool {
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

fn markdown_tokens(text: &str) -> Vec<(usize, usize, Kind)> {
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
fn kind_color(kind: Kind, dark: bool) -> Color32 {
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

/// Editor text as in VS Code: 14px, line height 1.5x on macOS (1.35x elsewhere).
const EDITOR_FONT: f32 = 14.0;
const EDITOR_LINE: f32 = if cfg!(target_os = "macos") { 21.0 } else { 19.0 };

/// The text as a layout job: plain between the coloured runs, never wrapped.
fn layout_job(text: &str, runs: &[(usize, usize, Kind)], font: &egui::FontId, plain: Color32, dark: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let fmt = |color| TextFormat { font_id: font.clone(), color, line_height: Some(EDITOR_LINE), ..Default::default() };
    let mut at = 0;
    for &(s, e, kind) in runs {
        if s < at || e > text.len() || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
            continue;
        }
        if s > at {
            job.append(&text[at..s], 0.0, fmt(plain));
        }
        job.append(&text[s..e], 0.0, fmt(kind_color(kind, dark)));
        at = e;
    }
    if at < text.len() {
        job.append(&text[at..], 0.0, fmt(plain));
    }
    job
}

// TextEdit keeps the entire source for undo, clipboard and IME. Outside the
// viewport, share unpainted rows by character count so global cursor offsets
// remain valid. Always shape the caret neighbourhood for vertical navigation.
fn source_viewport(
    ui: &egui::Ui, text: &str, runs: &[(usize, usize, Kind)], visible: std::ops::Range<usize>,
    caret: usize, viewport: egui::Rect, font: &egui::FontId, plain: Color32, dark: bool,
) -> std::sync::Arc<egui::Galley> {
    use std::sync::Arc;
    let scale = ui.ctx().pixels_per_point();
    let format = TextFormat { font_id: font.clone(), color: plain, line_height: Some(EDITOR_LINE), ..Default::default() };
    let job = LayoutJob::simple_format(text.to_owned(), format.clone());
    ui.fonts_mut(|fonts| {
        let mut blanks = HashMap::new();
        let mut rows = Vec::new();
        let mut byte = 0;
        let mut character = 0;
        let mut after_caret = false;
        for (i, line) in text.split('\n').enumerate() {
            let count = line.chars().count();
            let at_caret = (character..=character + count).contains(&caret);
            let end = byte + line.len();
            let row = if visible.contains(&i) || at_caret || after_caret {
                // Minified ASCII has fixed advances. Shape only the horizontal
                // window, retaining all hit-test positions for Home/End/selection.
                let wide = count > 16_384 && line.is_ascii() && !line.contains('\t');
                let width = fonts.glyph_width(font, '0');
                let skip = if wide { ((viewport.left() / width) as usize).saturating_sub(64).min(count - 1) } else { 0 };
                let lo = byte + skip;
                let hi = if wide { end.min(lo + (viewport.width() / width).ceil() as usize + 128) } else { end };
                let start = runs.partition_point(|r| r.1 <= lo);
                let local: Vec<_> = runs[start..].iter().take_while(|r| r.0 < hi)
                    .map(|&(a, b, kind)| (a.max(lo) - lo, b.min(hi) - lo, kind)).collect();
                let mut layout = layout_job(&text[lo..hi], &local, font, plain, dark);
                if line.is_empty() {
                    layout = LayoutJob::simple_format(String::new(), format.clone());
                }
                let mut shaped = fonts.layout_job(layout);
                if wide {
                    let galley = Arc::make_mut(&mut shaped);
                    let row = Arc::make_mut(&mut galley.rows[0].row);
                    let delta = egui::vec2(skip as f32 * width, 0.);
                    row.visuals.mesh.translate(delta);
                    row.visuals.mesh_bounds = row.visuals.mesh_bounds.translate(delta);
                    let window = std::mem::take(&mut row.glyphs);
                    let last = row.visuals.glyph_vertex_range.end as u32;
                    row.glyphs = line.bytes().enumerate().map(|(col, ch)| {
                        let mut glyph = window[0].clone();
                        glyph.chr = ch as char;
                        glyph.pos.x = col as f32 * width;
                        glyph.first_vertex = if col < skip { 0 } else {
                            window.get(col - skip).map_or(last, |g| g.first_vertex)
                        };
                        glyph
                    }).collect();
                    row.size.x = count as f32 * width;
                }
                shaped
            } else {
                Arc::clone(blanks.entry(count).or_insert_with(|| {
                    fonts.layout_job(LayoutJob::simple_format(" ".repeat(count), format.clone()))
                }))
            };
            rows.push(row);
            after_caret = at_caret;
            byte = end + 1;
            character += count + 1;
        }
        Arc::new(egui::Galley::concat(Arc::new(job), &rows, scale))
    })
}

// Keep every source character in the galley so selection, undo and search use the
// same offsets as TextEdit. Reveal syntax on the caret line for direct editing.
fn markdown_job(text: &str, caret: Option<usize>, p: &Palette) -> LayoutJob {
    use crate::ui::{bold_font, inline_ex, Style};
    let mut job = LayoutJob::default();
    let body = TextFormat {
        font_id: egui::FontId::proportional(15.0),
        line_height: Some(EDITOR_LINE),
        color: p.text,
        ..Default::default()
    };
    let hidden = TextFormat {
        font_id: egui::FontId::monospace(0.1),
        color: Color32::TRANSPARENT,
        ..body.clone()
    };
    let code = TextFormat {
        font_id: egui::FontId::monospace(EDITOR_FONT),
        background: p.weak.gamma_multiply(0.13),
        ..body.clone()
    };
    let mut start = 0;
    let mut fence = None;
    for row in text.split_inclusive('\n') {
        let line = row.strip_suffix('\n').unwrap_or(row);
        let end = start + row.chars().count();
        let active = caret.is_some_and(|at| at >= start && (at < end || (at == end && !row.ends_with('\n'))));
        start = end;
        let marker = if active { TextFormat { color: p.weak, ..body.clone() } } else { hidden.clone() };
        let trimmed = line.trim_start();
        let delimiter = trimmed.starts_with("```") || trimmed.starts_with("~~~");
        if fence.is_some() || delimiter {
            let mut fmt = &code;
            if fence.is_none() {
                let ch = trimmed.as_bytes()[0];
                fence = Some((ch, trimmed.bytes().take_while(|&b| b == ch).count()));
                fmt = &marker;
            } else if let Some((ch, len)) = fence {
                if trimmed.trim_end().len() >= len && trimmed.trim_end().bytes().all(|b| b == ch) {
                    fence = None;
                    fmt = &marker;
                }
            }
            job.append(line, 0.0, fmt.clone());
        } else {
            let mut base = body.clone();
            let level = trimmed.bytes().take_while(|&b| b == b'#').count();
            let mut prefix = 0;
            if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
                base.font_id = bold_font((20.0 - level as f32).max(15.0));
                base.color = p.accent;
                prefix = level + 1;
            } else if trimmed.starts_with("> ") {
                base.italics = true;
                base.color = p.weak;
                prefix = 2;
            } else if ["- ", "* ", "+ "].iter().any(|m| trimmed.starts_with(m)) {
                prefix = 2;
            }
            let offset = line.len() - trimmed.len();
            if offset > 0 {
                job.append(&line[..offset], 0.0, body.clone());
            }
            if prefix > 0 {
                let fmt = if level > 0 { marker.clone() } else { TextFormat { color: p.accent, ..body.clone() } };
                job.append(&trimmed[..prefix], 0.0, fmt);
            }
            let mut rest = &trimmed[prefix..];
            // Bound work on minified files and pathological unmatched delimiters.
            if rest.len() <= 8192 {
                for (style, run, url) in inline_ex(rest) {
                    let (left, right) = match style {
                        Style::Plain => (0, 0),
                        Style::Bold => (2, 2),
                        Style::Italic | Style::Code => (1, 1),
                        Style::Link => (if rest.starts_with("![") { 2 } else { 1 }, url.len() + 3),
                    };
                    let mut fmt = base.clone();
                    match style {
                        Style::Plain => {}
                        Style::Bold => fmt.font_id = bold_font(base.font_id.size),
                        Style::Italic => fmt.italics = true,
                        Style::Code => fmt = code.clone(),
                        Style::Link => {
                            fmt.color = p.link;
                            fmt.underline = egui::Stroke::new(1.0, p.link);
                        }
                    }
                    let finish = left + run.len();
                    if left > 0 { job.append(&rest[..left], 0.0, marker.clone()); }
                    job.append(&run, 0.0, fmt);
                    if right > 0 { job.append(&rest[finish..finish + right], 0.0, marker.clone()); }
                    rest = &rest[finish + right..];
                }
            }
            if !rest.is_empty() { job.append(rest, 0.0, base); }
        }
        if row.ends_with('\n') { job.append("\n", 0.0, body.clone()); }
    }
    job
}

#[test]
fn markdown_live_edit_keeps_source_offsets() {
    let p = crate::theme::palette(true);
    let text = "# 中文 **bold**\n- *item* [链接](地址) ![图](a.png)\r\n```rs\n**literal**\n```\n> `x`";
    for caret in [None, Some(0), Some(15), Some(text.chars().count())] {
        let job = markdown_job(text, caret, &p);
        assert_eq!(job.text, text);
        assert_eq!(job.sections[0].format.color == Color32::TRANSPARENT, caret != Some(0));
        assert!(job.sections.iter().any(|s| &text[s.byte_range.start.0..s.byte_range.end.0] == "**literal**"));
    }
}

// ---------------------------------------------------------------- the view

/// What the code view asks the app to do.
pub enum Ask {
    /// Show the dialog that adds a project.
    AddProject,
}

#[derive(Default)]
pub struct CodeView {
    /// The project whose folder the explorer shows.
    pub project: Option<String>,
    expanded: HashSet<PathBuf>,
    /// Project folders folded shut in the explorer (a project with several folders lists each as a top row).
    collapsed_roots: HashSet<PathBuf>,
    listings: HashMap<PathBuf, std::rc::Rc<Vec<Entry>>>,
    pub tabs: Vec<OpenFile>,
    pub active: usize,
    /// A file tab (`active`) is in front; else the conversation.
    pub file_front: bool,
    /// A tab with unsaved changes that the user is closing.
    closing: Option<usize>,
    pub notice: Option<String>,
    /// The project folders the explorer shows, for relative paths.
    roots: Vec<PathBuf>,
    /// A file copied or cut in the explorer (true when cut), waiting to be pasted.
    clip: Option<(PathBuf, bool)>,
    /// Files the user chose "Add to chat" for; the chat takes them.
    pub chat_refs: Vec<PathBuf>,
    /// Cursor position of the active file, for the status bar.
    cursor: (usize, usize),
    /// A file or folder being created, renamed or deleted, and the name typed for it.
    op: Option<FileOp>,
    op_text: String,
    op_error: Option<String>,
    op_focus: bool,
    find: Find,
    matches: Vec<(usize, usize)>,
    matches_key: u64,
    /// Further carets next to the one the text field keeps (multi-cursor editing).
    extras: Vec<Sel>,
    extras_file: Option<PathBuf>,
    /// Scroll offset, window height and content height of the text, from the last frame.
    scroll: (f32, f32, f32),
    scroll_to: Option<f32>,
    /// Character offset to bring into view, and a selection to make.
    jump: Option<usize>,
    select: Option<(usize, usize)>,
    /// The open completion list.
    sugg: Option<crate::complete::Suggest>,
    /// Predicted code after the caret (needs an agent): switched on by the window, asked for through `completion_req`.
    pub inline_on: bool,
    pub completion_req: Option<CompletionReq>,
    gh: GhostState,
    /// Selected text the user sent to the chat from the editor's menu (file name, language, code); the window takes it.
    pub to_chat: Option<(String, String, String)>,
    /// The selection when the editor's right-click menu opened (character offsets).
    menu_sel: (usize, usize),
    /// The selection of the last frame without a right-press.
    last_sel: (usize, usize),
}

/// The agent's prediction of what follows the caret, shown greyed in until it is taken (Tab),
/// dismissed (Esc) or typed over.
#[derive(Debug, Clone, PartialEq)]
struct Ghost {
    /// Where it goes (character offset); it shows only while the caret is there.
    at: usize,
    text: String,
}

/// What the editor asks the agent for; the window sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionReq {
    pub id: u64,
    pub name: String,
    pub lang: String,
    pub prefix: String,
    pub suffix: String,
}

#[derive(Clone, Copy)]
enum MenuAct {
    Cut,
    Copy,
    Paste,
    SelectAll,
    ToChat,
}

/// How long the user must stop typing before the agent is asked, in seconds.
const GHOST_IDLE: f64 = 0.7;

#[derive(Default)]
struct GhostState {
    path: PathBuf,
    ghost: Option<Ghost>,
    /// Text length and caret of the last frame, to see what changed.
    key: (usize, usize),
    len: usize,
    /// When the text or caret last changed (seconds), and whether it was an edit.
    since: f64,
    edited: bool,
    /// The state a request was already sent for, and the request that may still be answered.
    sent: Option<(usize, usize)>,
    pending: Option<u64>,
    next_id: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FileOp {
    NewFile(PathBuf),
    NewDir(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
}

#[derive(Default)]
struct Find {
    open: bool,
    focus: bool,
    prefill: bool,
    query: String,
    replace: String,
    case: bool,
}

impl CodeView {
    pub fn open(&mut self, path: &Path) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            self.file_front = true;
            return;
        }
        match OpenFile::load(path) {
            Ok(f) => {
                self.tabs.push(f);
                self.active = self.tabs.len() - 1;
                self.file_front = true;
                self.notice = None;
            }
            Err(e) => self.notice = Some(e),
        }
    }

    /// Developer aid for screenshots: the find bar open on `query`, extra carets as `(from, to)`.
    pub fn demo(&mut self, query: &str, carets: &[(usize, usize)]) {
        if !query.is_empty() {
            self.find.open = true;
            self.find.query = query.to_string();
        }
        self.extras = carets.iter().map(|&(a, b)| Sel { anchor: a, head: b }).collect();
        self.extras_file = self.tabs.first().map(|t| t.path.clone());
    }

    /// The agent's answer to a `CompletionReq`; ignored when the user has typed on since.
    pub fn completion_arrived(&mut self, id: u64, text: String) {
        if self.gh.pending == Some(id) {
            self.gh.pending = None;
            if !text.trim().is_empty() {
                self.gh.ghost = Some(Ghost { at: self.gh.key.1, text });
            }
        }
    }

    pub fn refresh(&mut self) {
        self.listings.clear();
    }

    /// Opens another project's folder: tabs of the old one stay open.
    pub fn set_project(&mut self, id: Option<String>) {
        if self.project != id {
            self.project = id;
            self.expanded.clear();
            self.listings.clear();
        }
    }

    fn close(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.tabs.remove(i);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            }
        }
        self.closing = None;
    }

    pub fn save_active(&mut self) {
        if let Some(f) = self.tabs.get_mut(self.active) {
            match f.save() {
                Ok(()) => self.notice = None,
                Err(e) => self.notice = Some(trf("Could not save {}: {}", &[&f.name(), &e])),
            }
        }
    }

    /// The explorer: the folder tree of each project folder, rows that open files. With one folder
    /// its entries sit at the top; with several, each folder is a row that folds open and shut.
    pub fn explorer(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], scm: &crate::scm::Scm, p: &Palette) {
        let active = self.tabs.get(self.active).map(|t| t.path.clone());
        self.roots = roots.to_vec();
        let mut open: Option<PathBuf> = None;
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let [root] = roots {
                self.tree(ui, root, 0, &active, &mut open, scm, p);
                return;
            }
            for root in roots {
                let shut = self.collapsed_roots.contains(root);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 28.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(root.display().to_string());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                }
                icons::paint(ui.painter(), if shut { Icon::ChevronRight } else { Icon::ChevronDown }, egui::Rect::from_center_size(egui::pos2(rect.left() + 16.0, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string());
                ui.painter().text(egui::pos2(rect.left() + 32.0, rect.center().y), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), p.text);
                if resp.clicked() && !self.collapsed_roots.remove(root) {
                    self.collapsed_roots.insert(root.clone());
                }
                if !shut {
                    self.tree(ui, root, 1, &active, &mut open, scm, p);
                }
            }
        });
        if let Some(path) = open {
            self.open(&path);
        }
    }

    fn tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize, active: &Option<PathBuf>, open: &mut Option<PathBuf>, scm: &crate::scm::Scm, p: &Palette) {
        let entries = self.listings.entry(dir.to_path_buf()).or_insert_with(|| std::rc::Rc::new(list_dir(dir))).clone();
        for e in entries.iter() {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 28.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let selected = active.as_deref() == Some(e.path.as_path());
            if selected {
                ui.painter().rect_filled(rect, 6.0, p.bubble);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
            }
            let x = rect.left() + 8.0 + depth as f32 * 14.0;
            let open_dir = e.dir && self.expanded.contains(&e.path);
            if e.dir {
                icons::paint(ui.painter(), if open_dir { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(x + 8.0, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
            }
            if !e.dir {
                paint_file_icon_sized(ui.painter(), &e.name, egui::pos2(x + 8.0, rect.center().y), p, 24.0);
            }
            let deco = scm.decoration(&e.path, e.dir);
            let dark = p.bg.r() < 128;
            let name_color = deco.map_or(p.text, |(k, _)| k.color(dark));
            let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - if deco.is_some() { 22.0 } else { 4.0 }, rect.max.y)));
            clip.text(egui::pos2(x + 24.0, rect.center().y), egui::Align2::LEFT_CENTER, &e.name, egui::FontId::proportional(14.0), name_color);
            if let Some((k, letter)) = deco {
                let c = k.color(dark);
                match letter {
                    // a file: its status letter
                    Some(l) if k != crate::scm::Deco::Ignored => {
                        ui.painter().text(egui::pos2(rect.right() - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, l, egui::FontId::proportional(12.0), c);
                    }
                    // a folder with changes inside: a dot, as VS Code draws
                    None if k != crate::scm::Deco::Ignored => {
                        ui.painter().circle_filled(egui::pos2(rect.right() - 14.0, rect.center().y), 3.0, c.gamma_multiply(0.7));
                    }
                    _ => {}
                }
            }
            if resp.clicked() {
                if e.dir {
                    if !self.expanded.remove(&e.path) {
                        self.expanded.insert(e.path.clone());
                    }
                } else {
                    *open = Some(e.path.clone());
                }
            }
            let mut pending = None;
            let mut paste: Option<PathBuf> = None;
            resp.context_menu(|ui| {
                let target = if e.dir { e.path.clone() } else { e.path.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
                if ui.button(tr("New file")).clicked() {
                    pending = Some(FileOp::NewFile(target.clone()));
                    ui.close();
                }
                if ui.button(tr("New folder")).clicked() {
                    pending = Some(FileOp::NewDir(target.clone()));
                    ui.close();
                }
                ui.separator();
                if !e.dir && ui.button(tr("Open with default app")).clicked() {
                    open_external(&e.path, false);
                    ui.close();
                }
                if ui.button(if cfg!(target_os = "macos") { tr("Reveal in Finder") } else { tr("Reveal in file manager") }).clicked() {
                    open_external(&e.path, true);
                    ui.close();
                }
                if !e.dir && ui.button(tr("Add file to chat")).clicked() {
                    self.chat_refs.push(e.path.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Cut")).clicked() {
                    self.clip = Some((e.path.clone(), true));
                    ui.close();
                }
                if ui.button(tr("Copy")).clicked() {
                    self.clip = Some((e.path.clone(), false));
                    ui.close();
                }
                if ui.add_enabled(self.clip.is_some(), egui::Button::new(tr("Paste"))).clicked() {
                    paste = Some(target.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Copy path")).clicked() {
                    ui.ctx().copy_text(e.path.display().to_string());
                    ui.close();
                }
                if ui.button(tr("Copy relative path")).clicked() {
                    let rel = self.roots.iter().find_map(|r| e.path.strip_prefix(r).ok()).unwrap_or(&e.path);
                    ui.ctx().copy_text(rel.display().to_string());
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Rename")).clicked() {
                    pending = Some(FileOp::Rename(e.path.clone()));
                    ui.close();
                }
                if ui.button(tr("Delete")).clicked() {
                    pending = Some(FileOp::Delete(e.path.clone()));
                    ui.close();
                }
            });
            if let Some(op) = pending {
                self.begin(op);
            }
            if let Some(dir) = paste {
                self.paste_into(&dir);
            }
            if e.dir && self.expanded.contains(&e.path) {
                self.tree(ui, &e.path, depth + 1, active, open, scm, p);
            }
        }
    }

    /// The strip above the center: the conversation first, then one tab per open file.
    pub fn tab_strip(&mut self, ui: &mut egui::Ui, p: &Palette, chat_title: &str) {
        let mut switch = None;
        let mut close = None;
        let mut chat = false;
        let font = egui::TextStyle::Body.resolve(ui.style());
        // one-line label, cut with an ellipsis past `max` points
        let label = |ui: &egui::Ui, text: String, color: Color32, max: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font.clone(), color);
            job.wrap = egui::text::TextWrapping { max_width: max, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            ui.painter().layout_job(job)
        };
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // the conversation is the first tab and stays
            {
                let on = !self.file_front;
                let galley = label(ui, chat_title.to_string(), if on { p.text } else { p.weak }, 210.0);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 44.0, crate::theme::TOP_TAB_HEIGHT), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(chat_title);
                if on {
                    ui.painter().rect(rect, 8.0, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 8.0, p.bubble);
                }
                icons::paint(ui.painter(), Icon::Chat, egui::Rect::from_center_size(egui::pos2(rect.left() + 17.0, rect.center().y), egui::vec2(14.0, 14.0)), if on { p.accent } else { p.weak });
                ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                chat = resp.clicked();
            }
            egui::ScrollArea::horizontal().id_salt("code_tabs").auto_shrink([true, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (i, t) in self.tabs.iter().enumerate() {
                        let on = self.file_front && i == self.active;
                        let title = if t.dirty() { format!("● {}", t.name()) } else { t.name() };
                        let galley = label(ui, title, if on { p.text } else { p.weak }, 170.0);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 66.0, crate::theme::TOP_TAB_HEIGHT), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t.path.display().to_string());
                        if on {
                            ui.painter().rect(rect, 8.0, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 8.0, p.bubble);
                        }
                        paint_file_icon(ui.painter(), &t.name(), egui::pos2(rect.left() + 17.0, rect.center().y), p);
                        // Center the visible filename glyphs, excluding the font's extra line spacing.
                        let text_center = if galley.mesh_bounds.is_positive() {
                            galley.mesh_bounds.center().y
                        } else {
                            galley.rect.center().y
                        };
                        ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - text_center), galley, p.text);
                        let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(18.0, 18.0));
                        let xr = ui.interact(x, resp.id.with("x"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if xr.hovered() {
                            ui.painter().rect_filled(x, 5.0, p.line);
                        }
                        if on || resp.hovered() || xr.hovered() {
                            icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), p.weak);
                        }
                        if xr.clicked() {
                            close = Some(i);
                        } else if resp.clicked() {
                            switch = Some(i);
                        }
                    }
                });
            });
        });
        if chat {
            self.file_front = false;
        }
        if let Some(i) = switch {
            self.active = i;
            self.file_front = true;
        }
        if let Some(i) = close {
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
    }

    pub fn has_prompt(&self) -> bool {
        self.closing.is_some_and(|i| i < self.tabs.len()) || self.notice.is_some()
    }

    /// The unsaved-changes question of a tab being closed, and the last error.
    pub fn close_prompt(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // unsaved changes of a tab being closed
        if let Some(i) = self.closing.filter(|i| *i < self.tabs.len()) {
            let name = self.tabs[i].name();
            let mut action = None;
            egui::Frame::new().fill(p.warn_fill).stroke(egui::Stroke::new(1.0, p.warn_line)).corner_radius(10).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(trf("Save changes to {} before closing?", &[&name]));
                    if ui.button(tr("Save")).clicked() {
                        action = Some(0);
                    }
                    if ui.button(tr("Discard")).clicked() {
                        action = Some(1);
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        action = Some(2);
                    }
                });
            });
            match action {
                Some(0) => {
                    self.active = i;
                    self.save_active();
                    if !self.tabs[i].dirty() {
                        self.close(i);
                    }
                }
                Some(1) => self.close(i),
                Some(2) => self.closing = None,
                _ => {}
            }
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).color(p.bad));
        }
    }

    /// The editor: tabs, the path of the file, its text with line numbers, a status line.
    pub fn editor(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], p: &Palette) {
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save_active();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) && !self.tabs.is_empty() {
            self.find.open = true;
            self.find.focus = true;
            self.find.prefill = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W)) && !self.tabs.is_empty() {
            let i = self.active;
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
        // other tabs of the same language feed the word suggestions
        let split = self.active.min(self.tabs.len());
        let (head, tail) = self.tabs.split_at_mut(split);
        let Some((file, rest)) = tail.split_first_mut() else {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 3.0).max(20.0));
                ui.label(RichText::new(tr("Open a file from the explorer")).color(p.weak).size(16.0));
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Cmd+S saves")).color(p.weak).small());
            });
            return;
        };
        let others: Vec<&str> = head.iter().chain(rest.iter()).filter(|t| t.lang == file.lang).map(|t| t.text.as_str()).collect();
        // path under the tabs: project-relative, split into its parts
        let rel = roots.iter().find_map(|r| file.path.strip_prefix(r).ok()).unwrap_or(&file.path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "  ›  ");
        ui.add_space(2.0);
        if file.lang == Lang::Markdown {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Preview, tr("Live preview"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Inline, tr("Inline edit"));
                ui.selectable_value(&mut file.markdown_mode, MarkdownMode::Source, tr("Markdown source"));
                ui.add(egui::Label::new(RichText::new(rel).small().color(p.weak)).truncate());
            });
        } else {
            ui.label(RichText::new(rel).small().color(p.weak));
        }
        ui.add_space(4.0);

        let ctx = ui.ctx().clone();
        let dark = ui.visuals().dark_mode;
        let font = egui::FontId::monospace(EDITOR_FONT);
        let edit_id = ui.make_persistent_id(("code_edit", &file.path));
        let find_id = ui.make_persistent_id("code_find");
        if file.lang == Lang::Markdown && file.markdown_mode == MarkdownMode::Preview {
            if self.find.open || self.select.is_some() || self.scroll_to.is_some() {
                file.markdown_mode = MarkdownMode::Inline;
            } else {
                ctx.memory_mut(|m| m.surrender_focus(edit_id));
                if let Some(target) = crate::ui::document::show(ui, &file.path, &file.text) {
                    self.open(&target);
                }
                return;
            }
        }
        if self.extras_file.as_deref() != Some(file.path.as_path()) {
            self.extras.clear();
            self.extras_file = Some(file.path.clone());
        }
        let total = file.text.chars().count();

        // the caret the text field keeps
        let mut state = egui::TextEdit::load_state(&ctx, edit_id).unwrap_or_default();
        let mut prim = state.cursor.char_range().map(|r| Sel { anchor: r.secondary.index.0.min(total), head: r.primary.index.0.min(total) }).unwrap_or(Sel::at(0));
        let prim_before = prim;
        let mut state_changed = false;
        if let Some((a, b)) = self.select.take() {
            prim = Sel { anchor: a.min(total), head: b.min(total) };
            state_changed = true;
        }

        // ---- find and replace
        if self.find.open && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.find.open = false;
        }
        if self.find.prefill {
            self.find.prefill = false;
            let (lo, hi) = prim.range();
            if hi > lo && hi - lo < 200 {
                let sel: String = file.text.chars().skip(lo).take(hi - lo).collect();
                if !sel.contains('\n') {
                    self.find.query = sel;
                }
            }
        }
        if self.find.open && !self.find.query.is_empty() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&file.text, &self.find.query, self.find.case).hash(&mut h);
            let key = h.finish();
            if key != self.matches_key {
                self.matches = edit::find_all(&file.text, &self.find.query, self.find.case);
                self.matches_key = key;
            }
        } else {
            self.matches.clear();
            self.matches_key = 0;
        }
        if self.find.open {
            let mut nav: Option<(bool, bool)> = None; // (back, incremental)
            let mut replace = 0;
            let shift = ui.input(|i| i.modifiers.shift);
            egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.find.query).id(find_id).hint_text(tr("Find")).desired_width(220.0));
                    if self.find.focus {
                        r.request_focus();
                        self.find.focus = false;
                    }
                    if r.changed() {
                        nav = Some((false, true));
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        nav = Some((shift, false));
                        r.request_focus();
                    }
                    if ui.selectable_label(self.find.case, "Aa").on_hover_text(tr("Match case")).clicked() {
                        self.find.case = !self.find.case;
                    }
                    let here = self.matches.iter().position(|m| *m == prim.range());
                    let count = if self.find.query.is_empty() {
                        String::new()
                    } else if self.matches.is_empty() {
                        tr("No results").to_string()
                    } else {
                        format!("{} / {}", here.map_or("–".to_string(), |i| (i + 1).to_string()), self.matches.len())
                    };
                    ui.label(RichText::new(count).small().color(p.weak));
                    if icons::button(ui, Icon::ArrowUp, tr("Previous match"), false, p).clicked() {
                        nav = Some((true, false));
                    }
                    if icons::button(ui, Icon::ArrowDown, tr("Next match"), false, p).clicked() {
                        nav = Some((false, false));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::button(ui, Icon::Close, tr("Close"), false, p).clicked() {
                            self.find.open = false;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.find.replace).hint_text(tr("Replace")).desired_width(220.0));
                    if ui.button(tr("Replace")).clicked() {
                        replace = 1;
                    }
                    if ui.button(tr("Replace all")).clicked() {
                        replace = 2;
                    }
                });
            });
            ui.add_space(4.0);
            let mut go_to = None;
            if replace == 1 && self.matches.contains(&prim.range()) {
                let (s, _) = prim.range();
                file.text = edit::replace_matches(&file.text, &[prim.range()], &self.find.replace);
                let after = s + self.find.replace.chars().count();
                let m = edit::find_all(&file.text, &self.find.query, self.find.case);
                go_to = edit::step(&m, after, false).map(|i| m[i]).or(Some((after, after)));
                self.extras.clear();
            } else if replace == 1 {
                nav = Some((false, false));
            } else if replace == 2 && !self.matches.is_empty() {
                file.text = edit::replace_matches(&file.text, &self.matches, &self.find.replace);
                self.extras.clear();
            }
            if let Some((back, incremental)) = nav {
                let (lo, hi) = prim.range();
                let from = if back || incremental || !self.matches.contains(&(lo, hi)) { lo } else { hi };
                go_to = edit::step(&self.matches, from, back).map(|i| self.matches[i]);
            }
            if let Some((a, b)) = go_to {
                prim = Sel { anchor: a, head: b };
                state_changed = true;
                self.jump = Some(a);
            }
        }

        // ---- carets next to the primary one
        let focused = ctx.memory(|m| m.has_focus(edit_id));
        let mut multi_changed = false;
        if focused {
            let mut all = vec![prim];
            all.extend(self.extras.iter().copied());
            let mut grew = false;
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::L)) {
                let mut one = vec![prim];
                if edit::select_all_occurrences(&file.text, &mut one) {
                    all = one;
                    grew = true;
                }
            } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::D)) {
                grew = edit::add_next_occurrence(&file.text, &mut all);
            }
            if grew {
                if let Some(last) = all.last() {
                    self.jump = Some(last.head);
                }
                prim = all[0];
                self.extras = all[1..].to_vec();
                multi_changed = true;
            }
        }
        if focused && !self.extras.is_empty() {
            enum Step {
                Do(String),
                Back,
                Del,
            }
            let mut steps: Vec<Step> = Vec::new();
            let mut clear = false;
            ui.input_mut(|i| {
                i.events.retain(|e| match e {
                    egui::Event::Text(s) | egui::Event::Paste(s) => {
                        steps.push(Step::Do(s.replace("\r\n", "\n")));
                        false
                    }
                    egui::Event::Key { key, pressed: true, modifiers, .. } => match key {
                        Key::Backspace if !modifiers.command && !modifiers.alt => {
                            steps.push(Step::Back);
                            false
                        }
                        Key::Delete if !modifiers.command && !modifiers.alt => {
                            steps.push(Step::Del);
                            false
                        }
                        Key::Enter if !modifiers.command => {
                            steps.push(Step::Do("\n".into()));
                            false
                        }
                        Key::Tab if !modifiers.shift && !modifiers.command => {
                            steps.push(Step::Do("    ".into()));
                            false
                        }
                        Key::Escape | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                            clear = true;
                            true
                        }
                        _ => true,
                    },
                    egui::Event::Cut => {
                        clear = true;
                        true
                    }
                    egui::Event::PointerButton { pressed: true, modifiers, .. } if !modifiers.alt => {
                        clear = true;
                        true
                    }
                    _ => true,
                })
            });
            if clear {
                self.extras.clear();
            } else if !steps.is_empty() {
                let mut all = vec![prim];
                all.extend(self.extras.iter().copied());
                let mut p_idx = 0;
                for s in steps {
                    p_idx = match &s {
                        Step::Do(t) => edit::apply(&mut file.text, &mut all, p_idx, Edit::Insert(t)),
                        Step::Back => edit::apply(&mut file.text, &mut all, p_idx, Edit::Backspace),
                        Step::Del => edit::apply(&mut file.text, &mut all, p_idx, Edit::Delete),
                    };
                }
                prim = all[p_idx.min(all.len() - 1)];
                self.extras = all.iter().enumerate().filter(|(n, _)| *n != p_idx).map(|(_, s)| *s).collect();
                multi_changed = true;
            }
        }
        // ---- completion: keys for the open list, and what triggers one
        let mut gh = std::mem::take(&mut self.gh);
        let inline_on = self.inline_on;
        let mut req_out: Option<CompletionReq> = None;
        let mut sugg = self.sugg.take();
        let (invoke, typed) = if focused && self.extras.is_empty() {
            ui.input_mut(|i| {
                let invoke = i.consume_key(Modifiers::CTRL, Key::Space);
                let typed = i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t.chars().last().is_some_and(crate::complete::is_word_char)));
                (invoke, typed)
            })
        } else {
            (false, false)
        };
        let mut chosen = None;
        if let Some(s) = sugg.as_mut() {
            if focused && self.extras.is_empty() {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    s.items.clear();
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                    s.step(true);
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                    s.step(false);
                } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter)) {
                    chosen = Some(s.sel);
                }
            }
            // a click on a row (the rows are where they were drawn last frame)
            if let Some(pos) = ui.input(|i| if i.pointer.primary_pressed() { i.pointer.interact_pos() } else { None }) {
                if let Some((i, _)) = s.rows.iter().find(|(_, r)| r.contains(pos)) {
                    chosen = Some(*i);
                }
            }
        }
        sugg.take_if(|s| s.items.is_empty());
        if let Some((i, s)) = chosen.and_then(|i| sugg.take().map(|s| (i, s))) {
            if let Some(item) = s.items.get(i) {
                let at = crate::complete::accept(&mut file.text, s.start, prim.head.max(s.start), &item.label);
                prim = Sel::at(at);
                state_changed = true;
                ctx.memory_mut(|m| m.request_focus(edit_id));
            }
        }
        // the greyed prediction: Tab takes it, Esc dismisses it
        if sugg.is_none() && focused && self.extras.is_empty() {
            if let Some(g) = gh.ghost.clone().filter(|g| g.at == prim.head && prim.is_empty()) {
                let take = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
                let drop_it = !take && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                if take {
                    let at = crate::complete::accept(&mut file.text, g.at, g.at, &g.text);
                    prim = Sel::at(at);
                    state_changed = true;
                    gh.ghost = None;
                    // taking it is not typing: do not ask for the next one at once
                    gh.key = (file.text.len(), at);
                    gh.len = file.text.len();
                    gh.edited = false;
                }
                if drop_it {
                    gh.ghost = None;
                    gh.edited = false;
                }
            }
        }
        if state_changed || multi_changed {
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(prim.anchor), CCursor::new(prim.head))));
            state.store(&ctx, edit_id);
        }

        // ---- problems found in the text
        file.refresh(&ctx);
        let diags: Vec<crate::check::Diag> = file.diags.clone();
        let mut goto_problem = None;
        // ---- status line first, so the text gets what is left
        let (cursor_ln, cursor_col) = (self.cursor.0.max(1), self.cursor.1.max(1));
        let carets = 1 + self.extras.len();
        egui::Panel::bottom("code_status").show_separator_line(false).frame(egui::Frame::new().inner_margin(Margin { left: 4, right: 4, top: 4, bottom: 0 })).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(trf("Ln {}, Col {}", &[&cursor_ln.to_string(), &cursor_col.to_string()])).small().color(p.weak));
                if diags.is_empty() {
                    ui.label(RichText::new(tr("No problems")).small().color(p.weak));
                } else {
                    let caret = prim.range().0;
                    let next = diags.iter().find(|d| d.start > caret).or(diags.first()).map(|d| d.start);
                    let r = ui.add(egui::Label::new(RichText::new(trf("{} problems", &[&diags.len().to_string()])).small().color(p.bad)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(diags.iter().take(1).map(|d| format!("{}:{}  {}", d.line, d.col, d.msg)).collect::<String>());
                    if r.clicked() {
                        goto_problem = next;
                    }
                }
                if carets > 1 {
                    ui.label(RichText::new(trf("{} cursors", &[&carets.to_string()])).small().color(p.accent));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}   UTF-8   {}", file.lang.label(), if file.text.contains("\r\n") { "CRLF" } else { "LF" })).small().color(p.weak));
                });
            });
        });

        let lines = file.line_bytes.len();
        let digits = lines.to_string().len().max(3);
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let gutter_w = char_w * digits as f32 + 26.0;
        let gutter = if dark { Color32::from_rgb(0x85, 0x85, 0x85) } else { Color32::from_rgb(0x23, 0x78, 0x93) };
        // Keep the normal TextEdit for all interactions. On a newly opened large
        // tab, avoid shaping offscreen glyphs until the user actually edits it.
        file.editor_active |= focused || state_changed || self.find.open || self.jump.is_some()
            || !self.extras.is_empty() || file.lang == Lang::Markdown;
        let large = lines > 250 || file.text.len() > 16_384;

        // ---- the minimap on the right
        if ui.available_width() > 520.0 {
            let (off, vh, ch) = self.scroll;
            let mut want = None;
            egui::Panel::right("code_minimap").exact_size(92.0).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
                let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
                let pitch = (rect.height() / lines as f32).clamp(0.3, 3.0);
                let used = lines as f32 * pitch;
                let painter = ui.painter_at(rect);
                let plain = p.weak.gamma_multiply(0.55);
                let col_w = 0.7;
                for b in &file.blocks {
                    let y = rect.top() + b.line as f32 * pitch;
                    if y > rect.bottom() {
                        break;
                    }
                    let x = rect.left() + 6.0 + b.col as f32 * col_w;
                    if x > rect.right() - 3.0 {
                        continue;
                    }
                    let w = (b.len as f32 * col_w).max(1.0).min(rect.right() - 3.0 - x);
                    let color = b.kind.map(|k| kind_color(k, dark)).unwrap_or(plain);
                    painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, (pitch * 0.8).max(1.0))), 0.0, color);
                }
                for d in &diags {
                    let y = rect.top() + (d.line - 1) as f32 * pitch;
                    if y <= rect.bottom() {
                        painter.rect_filled(egui::Rect::from_min_size(egui::pos2(rect.right() - 4.0, y), egui::vec2(3.0, (pitch).max(2.0))), 0.0, p.bad);
                    }
                }
                if ch > vh && ch > 0.0 {
                    let ratio = used / ch;
                    let top = rect.top() + off * ratio;
                    let view = egui::Rect::from_min_size(egui::pos2(rect.left(), top), egui::vec2(rect.width(), (vh * ratio).max(10.0)));
                    painter.rect_filled(view, 2.0, p.accent.gamma_multiply(0.16));
                    painter.rect_stroke(view, 2.0, egui::Stroke::new(1.0, p.accent.gamma_multiply(0.5)), egui::StrokeKind::Inside);
                    if resp.dragged() || resp.clicked() {
                        if let Some(pos) = resp.interact_pointer_pos() {
                            want = Some(((pos.y - rect.top()) / ratio - vh / 2.0).clamp(0.0, (ch - vh).max(0.0)));
                        }
                    }
                }
                resp.on_hover_cursor(egui::CursorIcon::Default);
            });
            if want.is_some() {
                self.scroll_to = want;
            }
        }

        // ---- line numbers and the text
        let plain = p.text;
        let jump = self.jump.take();
        let matches = &self.matches;
        let diags = &diags;
        let extras = &mut self.extras;
        let sugg_ref = &mut sugg;
        let gh_ref = &mut gh;
        let req_ref = &mut req_out;
        let now = ui.input(|i| i.time);
        let others = &others;
        let mut new_cursor = None;
        let menu_sel_ref = &mut self.menu_sel;
        let last_sel_ref = &mut self.last_sel;
        let mut restore: Option<(usize, usize)> = None;
        let sel_restore = &mut restore;
        let mut menu_act: Option<MenuAct> = None;
        let act_ref = &mut menu_act;
        let mut area = egui::ScrollArea::both().id_salt(("code_text", file.path.clone())).auto_shrink([false, false]);
        if let Some(y) = self.scroll_to.take() {
            area = area.vertical_scroll_offset(y);
        }
        let sa = area.show_viewport(ui, |ui, viewport| {
            let first = ((viewport.top() / EDITOR_LINE).floor() as usize).saturating_sub(1).min(lines - 1);
            let end = ((viewport.bottom() / EDITOR_LINE).ceil() as usize + 2).min(lines).max(first + 1);
            let top = first as f32 * EDITOR_LINE;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let numbers: String = (first + 1..=end).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
                ui.allocate_ui_with_layout(egui::vec2(gutter_w, 0.0), egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.set_width(gutter_w);
                    ui.add_space(top);
                    ui.add(egui::Label::new(RichText::new(numbers).font(font.clone()).line_height(Some(EDITOR_LINE)).color(gutter)).selectable(false));
                });
                ui.add_space(10.0);
                let runs = &file.tokens;
                if large && !file.editor_active {
                    let origin = ui.cursor().min;
                    let size = egui::vec2((file.max_columns as f32 * char_w).max(ui.available_width()), lines as f32 * EDITOR_LINE);
                    let rect = egui::Rect::from_min_size(origin, size);
                    let pressed = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos()
                        .is_some_and(|pos| rect.intersect(ui.clip_rect()).contains(pos)));
                    if !pressed {
                        // Register the same widget id so the first press goes straight
                        // to TextEdit, including drag selection and context menus.
                        ui.allocate_space(size);
                        ui.interact(rect, edit_id, egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Text);
                        let mut lo = file.line_bytes[first];
                        let mut hi = file.line_bytes.get(end).map_or(file.text.len(), |n| n - 1);
                        let mut left = 0.;
                        if end == first + 1 && hi - lo > 16_384 {
                            let line = &file.text[lo..hi];
                            if line.is_ascii() && !line.contains('\t') {
                                let skip = ((viewport.left() / char_w) as usize).saturating_sub(32).min(line.len());
                                left = skip as f32 * char_w;
                                lo += skip;
                                hi = hi.min(lo + (viewport.width() / char_w).ceil() as usize + 64);
                            }
                        }
                        let start = runs.partition_point(|r| r.1 <= lo);
                        let visible: Vec<_> = runs[start..].iter().take_while(|r| r.0 < hi)
                            .map(|&(a, b, kind)| (a.max(lo) - lo, b.min(hi) - lo, kind)).collect();
                        let job = layout_job(&file.text[lo..hi], &visible, &font, plain, dark);
                        let galley = ui.fonts_mut(|f| f.layout_job(job));
                        ui.painter().galley(origin + egui::vec2(left, top), galley, plain);
                        return;
                    }
                    file.editor_active = true;
                }
                let live = file.lang == Lang::Markdown && file.markdown_mode == MarkdownMode::Inline;
                let caret = ctx.memory(|m| m.has_focus(edit_id)).then_some(prim.head);
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    if large && !live {
                        return source_viewport(ui, text.as_str(), runs, first.saturating_sub(4)..end + 4, prim.head, viewport, &font, plain, dark);
                    }
                    let job = if live {
                        markdown_job(text.as_str(), caret, p)
                    } else {
                        layout_job(text.as_str(), runs, &font, plain, dark)
                    };
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let out = egui::TextEdit::multiline(&mut file.text)
                    .id(edit_id)
                    .font(font.clone())
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .desired_width(f32::INFINITY)
                    .desired_rows(1)
                    .layouter(&mut layouter)
                    .show(ui);
                let offset = out.galley_pos.to_vec2();
                let total = file.text.chars().count();
                // a right-click would move the caret and drop the selection: put back the one from before it
                let rpress = out.response.hovered() && ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
                if rpress {
                    let (a, b) = *last_sel_ref;
                    *menu_sel_ref = (a.min(total), b.min(total));
                    *sel_restore = Some(*menu_sel_ref);
                    ui.ctx().request_repaint();
                } else if let Some(r) = out.cursor_range {
                    let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
                    *last_sel_ref = (a, b);
                    if out.response.long_touched() {
                        *menu_sel_ref = (a.min(total), b.min(total));
                    }
                }
                let msel = *menu_sel_ref;
                out.response.context_menu(|ui| {
                    let has = msel.1 > msel.0;
                    if ui.add_enabled(has, egui::Button::new(tr("Cut"))).clicked() {
                        *act_ref = Some(MenuAct::Cut);
                        ui.close();
                    }
                    if ui.add_enabled(has, egui::Button::new(tr("Copy"))).clicked() {
                        *act_ref = Some(MenuAct::Copy);
                        ui.close();
                    }
                    if ui.button(tr("Paste")).clicked() {
                        *act_ref = Some(MenuAct::Paste);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(tr("Select all")).clicked() {
                        *act_ref = Some(MenuAct::SelectAll);
                        ui.close();
                    }
                    if ui.add_enabled(has, egui::Button::new(tr("Insert selection into chat"))).clicked() {
                        *act_ref = Some(MenuAct::ToChat);
                        ui.close();
                    }
                });
                // completion: open on typing, refilter as the word changes, close when the caret leaves it
                let caret_now = out.cursor_range.filter(|r| r.is_empty()).map(|r| r.primary.index.0);
                match caret_now {
                    Some(c) if extras.is_empty() && out.response.has_focus() => {
                        if let Some(s) = sugg_ref.as_mut() {
                            if !s.update(&file.text, c) {
                                *sugg_ref = None;
                            }
                        } else if typed || invoke {
                            *sugg_ref = crate::complete::Suggest::open(&file.text, c, file.lang.keywords(), others, invoke);
                        }
                    }
                    _ => *sugg_ref = None,
                }
                if let (Some(s), Some(c)) = (sugg_ref.as_mut(), caret_now) {
                    let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(offset);
                    paint_suggest(ui.ctx(), s, at, p);
                }
                // the predicted code: follow what the user does, ask when they pause, show what comes back
                let (len, c) = (file.text.len(), caret_now);
                if gh_ref.path != file.path {
                    let next_id = gh_ref.next_id;
                    *gh_ref = GhostState { path: file.path.clone(), key: (len, c.unwrap_or(0)), len, since: now, next_id, ..Default::default() };
                }
                match c {
                    Some(c) if extras.is_empty() && out.response.has_focus() => {
                        if (len, c) != gh_ref.key {
                            let edited = len != gh_ref.len;
                            // typing what the prediction starts with keeps it, minus the typed part
                            let typed_on = edited && len == gh_ref.len + 1 && c == gh_ref.key.1 + 1;
                            let ch = file.text.chars().nth(c.wrapping_sub(1));
                            if let (Some(g), true, Some(ch)) = (gh_ref.ghost.as_mut(), typed_on, ch) {
                                if g.at + 1 == c && g.text.starts_with(ch) {
                                    g.text.drain(..ch.len_utf8());
                                    g.at = c;
                                } else {
                                    gh_ref.ghost = None;
                                }
                            } else {
                                gh_ref.ghost = None;
                            }
                            if gh_ref.ghost.as_ref().is_some_and(|g| g.text.is_empty()) {
                                gh_ref.ghost = None;
                            }
                            gh_ref.pending = None;
                            gh_ref.sent = None;
                            gh_ref.edited = edited && gh_ref.ghost.is_none();
                            gh_ref.key = (len, c);
                            gh_ref.len = len;
                            gh_ref.since = now;
                        }
                        if sugg_ref.is_some() {
                            gh_ref.ghost = None;
                        }
                        let rest_blank = file.text.chars().skip(c).take_while(|ch| *ch != '\n').all(char::is_whitespace);
                        if inline_on && gh_ref.edited && gh_ref.ghost.is_none() && sugg_ref.is_none() && rest_blank && gh_ref.sent != Some((len, c)) && len < 200_000 {
                            if now - gh_ref.since >= GHOST_IDLE {
                                let byte = |n: usize| file.text.char_indices().nth(n).map_or(file.text.len(), |(b, _)| b);
                                let at = byte(c);
                                let head = &file.text[..at];
                                let tail = &file.text[at..];
                                let from = head.rmatch_indices('\n').nth(80).map_or(0, |(i, _)| i + 1);
                                let to = tail.match_indices('\n').nth(30).map_or(tail.len(), |(i, _)| i);
                                gh_ref.next_id += 1;
                                gh_ref.pending = Some(gh_ref.next_id);
                                gh_ref.sent = Some((len, c));
                                *req_ref = Some(CompletionReq { id: gh_ref.next_id, name: file.name(), lang: file.lang.label().to_string(), prefix: head[from..].to_string(), suffix: tail[..to].to_string() });
                            } else {
                                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(GHOST_IDLE - (now - gh_ref.since) + 0.02));
                            }
                        }
                    }
                    _ => {
                        gh_ref.ghost = None;
                        gh_ref.pending = None;
                    }
                }
                if let (Some(g), Some(c)) = (gh_ref.ghost.as_ref(), caret_now) {
                    if g.at == c && sugg_ref.is_none() {
                        let at = out.galley.pos_from_cursor(CCursor::new(c)).translate(offset);
                        let row_h = at.height();
                        let grey = p.weak.gamma_multiply(0.85);
                        let lines: Vec<&str> = g.text.split('\n').collect();
                        let width = |l: &str| ui.fonts_mut(|f| f.glyph_width(&font, 'm')) * l.chars().count() as f32;
                        if lines.len() > 1 {
                            // lines below the caret cover the text that is there, as a preview
                            let w = lines[1..].iter().map(|l| width(l)).fold(0.0, f32::max) + 8.0;
                            let r = egui::Rect::from_min_size(egui::pos2(offset.x, at.top() + row_h), egui::vec2(w, row_h * (lines.len() - 1) as f32));
                            ui.painter().rect_filled(r, 0.0, p.bg);
                        }
                        for (n, l) in lines.iter().enumerate() {
                            let x = if n == 0 { at.left() } else { offset.x };
                            ui.painter().text(egui::pos2(x, at.top() + row_h * n as f32), egui::Align2::LEFT_TOP, l, font.clone(), grey);
                        }
                    }
                }
                let mut starts = vec![0usize];
                if !extras.is_empty() || !matches.is_empty() || !diags.is_empty() {
                    starts.extend(file.text.chars().enumerate().filter(|(_, c)| *c == '\n').map(|(i, _)| i + 1));
                }
                let clip = ui.clip_rect();
                let current = out.cursor_range.map(|r| {
                    let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
                    (a, b)
                });
                // find matches
                for &(s, e) in matches.iter().take(5000) {
                    for r in range_rects(&out.galley, &starts, s, e, total) {
                        let r = r.translate(offset);
                        if r.bottom() < clip.top() || r.top() > clip.bottom() {
                            continue;
                        }
                        let on = current == Some((s, e));
                        let c = if on { egui::Color32::from_rgba_unmultiplied(255, 150, 0, 110) } else { egui::Color32::from_rgba_unmultiplied(255, 200, 0, 70) };
                        ui.painter().rect_filled(r, 2.0, c);
                    }
                }
                // problems: a red wave under the text, the message on hover
                for (n, d) in diags.iter().enumerate() {
                    for r in range_rects(&out.galley, &starts, d.start, d.end, total) {
                        let r = r.translate(offset);
                        if r.bottom() < clip.top() || r.top() > clip.bottom() {
                            continue;
                        }
                        let y = r.bottom() - 1.0;
                        let mut pts = Vec::new();
                        let mut x = r.left();
                        let mut up = false;
                        while x < r.right() {
                            pts.push(egui::pos2(x, if up { y - 2.0 } else { y }));
                            x += 2.0;
                            up = !up;
                        }
                        pts.push(egui::pos2(r.right(), y));
                        ui.painter().add(egui::Shape::line(pts, egui::Stroke::new(1.2, p.bad)));
                        ui.interact(r, ui.make_persistent_id(("diag", n)), egui::Sense::hover()).on_hover_text(RichText::new(&d.msg).color(p.bad));
                    }
                }
                // the other carets
                for s in extras.iter() {
                    let (lo, hi) = s.range();
                    for r in range_rects(&out.galley, &starts, lo, hi, total) {
                        ui.painter().rect_filled(r.translate(offset), 2.0, p.accent.gamma_multiply(0.3));
                    }
                    let c = out.galley.pos_from_cursor(CCursor::new(s.head)).translate(offset);
                    ui.painter().line_segment([c.left_top(), c.left_bottom()], egui::Stroke::new(1.5, p.text));
                }
                if let Some(range) = out.cursor_range {
                    let c = range.primary.index.0;
                    let before: String = file.text.chars().take(c).collect();
                    let ln = before.matches('\n').count() + 1;
                    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
                    new_cursor = Some((ln, col));
                    // Alt+click adds a caret where the primary one was
                    if out.response.clicked() && ui.input(|i| i.modifiers.alt) {
                        let moved = Sel { anchor: range.secondary.index.0, head: c };
                        if prim_before.range() != moved.range() {
                            extras.push(prim_before);
                        }
                        let mut all = vec![moved];
                        all.extend(extras.iter().copied());
                        edit::normalize(&mut all, 0);
                        let keep: Vec<Sel> = all.into_iter().filter(|s| s.range() != moved.range()).collect();
                        *extras = keep;
                    }
                }
                if let Some(ci) = jump {
                    let r = out.galley.pos_from_cursor(CCursor::new(ci)).translate(offset);
                    ui.scroll_to_rect(r.expand2(egui::vec2(0.0, 40.0)), Some(egui::Align::Center));
                }
            });
        });
        if let Some(r) = restore {
            if r.1 > r.0 {
                self.select = Some(r);
            }
        }
        if let Some(act) = menu_act {
            let (lo, hi) = self.menu_sel;
            let byte = |t: &str, n: usize| t.char_indices().nth(n).map_or(t.len(), |(b, _)| b);
            let (bl, bh) = (byte(&file.text, lo), byte(&file.text, hi));
            let chosen = file.text[bl..bh].to_string();
            match act {
                MenuAct::Copy if !chosen.is_empty() => ctx.copy_text(chosen),
                MenuAct::Cut if !chosen.is_empty() => {
                    ctx.copy_text(chosen);
                    file.text.replace_range(bl..bh, "");
                    self.select = Some((lo, lo));
                }
                MenuAct::Paste => {
                    if let Some(t) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()).filter(|t| !t.is_empty()) {
                        let t = t.replace("\r\n", "\n");
                        file.text.replace_range(bl..bh, &t);
                        let at = lo + t.chars().count();
                        self.select = Some((at, at));
                    }
                }
                MenuAct::SelectAll => self.select = Some((0, file.text.chars().count())),
                MenuAct::ToChat if !chosen.is_empty() => self.to_chat = Some((file.name(), file.lang.label().to_string(), chosen)),
                _ => {}
            }
            if !matches!(act, MenuAct::Copy | MenuAct::ToChat) {
                self.extras.clear();
            }
        }
        self.sugg = sugg;
        self.gh = gh;
        if req_out.is_some() {
            self.completion_req = req_out;
        }
        self.scroll = (sa.state.clamped_offset().y, sa.inner_rect.height(), sa.content_size.y);
        if let Some(c) = new_cursor {
            self.cursor = c;
        }
        if let Some(at) = goto_problem {
            self.select = Some((at, at));
            self.jump = Some(at);
        }
    }

    // ------------------------------------------------------------ files

    /// Starts creating, renaming or deleting; `dialogs` asks for the name or the go-ahead.
    pub fn begin(&mut self, op: FileOp) {
        self.op_text = if let FileOp::Rename(p) = &op { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { String::new() };
        self.op_error = None;
        self.op_focus = true;
        self.op = Some(op);
    }

    fn explain(e: &str) -> String {
        match e {
            "Enter a name" | "A name cannot contain slashes" => tr(e).to_string(),
            _ => match e.strip_suffix(" already exists") {
                Some(n) => trf("{} already exists", &[n]),
                None => e.to_string(),
            },
        }
    }

    /// The dialog of the operation under way.
    pub fn dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(op) = self.op.clone() else { return };
        let title = match &op {
            FileOp::NewFile(_) => tr("New file"),
            FileOp::NewDir(_) => tr("New folder"),
            FileOp::Rename(_) => tr("Rename"),
            FileOp::Delete(_) => tr("Delete"),
        };
        let delete = matches!(op, FileOp::Delete(_));
        let (mut go, mut cancel) = (false, false);
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(320.0);
            if let FileOp::Delete(path) = &op {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ui.label(trf(if path.is_dir() { "Delete {} and everything in it? This cannot be undone." } else { "Delete {}? This cannot be undone." }, &[&name]));
            } else {
                let r = ui.add(egui::TextEdit::singleline(&mut self.op_text).desired_width(f32::INFINITY).hint_text(tr("Name")));
                if self.op_focus {
                    r.request_focus();
                    self.op_focus = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
            }
            if let Some(e) = &self.op_error {
                ui.label(RichText::new(e).color(p.bad));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(if delete { tr("Delete") } else { tr("OK") }).clicked() {
                    go = true;
                }
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        if cancel {
            self.op = None;
        } else if go {
            self.run_op(op);
        }
    }

    fn run_op(&mut self, op: FileOp) {
        let name = self.op_text.clone();
        let result: Result<(), String> = match op {
            FileOp::NewFile(dir) => edit::create_file(&dir, &name).map(|f| {
                self.expanded.insert(dir);
                self.listings.clear();
                self.open(&f);
            }),
            FileOp::NewDir(dir) => edit::create_dir(&dir, &name).map(|d| {
                self.expanded.insert(dir);
                self.expanded.insert(d);
                self.listings.clear();
            }),
            FileOp::Rename(path) => edit::rename(&path, &name).map(|new| self.moved(&path, &new)),
            FileOp::Delete(path) => edit::delete(&path).map(|()| self.removed(&path)),
        };
        match result {
            Ok(()) => {
                self.op = None;
                self.op_error = None;
            }
            Err(e) => self.op_error = Some(Self::explain(&e)),
        }
    }

    /// Puts the copied or cut file into `dir`, under a free name.
    fn paste_into(&mut self, dir: &Path) {
        let Some((src, cut)) = self.clip.clone() else { return };
        let Some(name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        if dir.starts_with(&src) {
            self.notice = Some(tr("Cannot paste a folder into itself").to_string());
            return;
        }
        let mut dest = dir.join(&name);
        if cut && dest == src {
            return;
        }
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (name.clone(), String::new()),
        };
        let mut n = 1;
        while dest.exists() {
            let suffix = if n == 1 { " copy".to_string() } else { format!(" copy {n}") };
            dest = dir.join(format!("{stem}{suffix}{ext}"));
            n += 1;
        }
        let result = if cut { std::fs::rename(&src, &dest) } else { copy_recursive(&src, &dest) };
        match result {
            Ok(()) => {
                if cut {
                    self.moved(&src, &dest);
                    self.clip = None;
                }
                self.expanded.insert(dir.to_path_buf());
                self.listings.clear();
                self.notice = None;
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// Tabs and open folders that were at `old` are now at `new`.
    fn moved(&mut self, old: &Path, new: &Path) {
        for t in &mut self.tabs {
            if let Ok(rest) = t.path.strip_prefix(old) {
                t.path = if rest.as_os_str().is_empty() { new.to_path_buf() } else { new.join(rest) };
                t.lang = Lang::of(&t.path);
            }
        }
        self.expanded = self.expanded.drain().map(|p| match p.strip_prefix(old) {
            Ok(rest) => new.join(rest),
            Err(_) => p,
        }).collect();
        self.listings.clear();
    }

    /// Tabs under `path` are closed, whatever they held.
    fn removed(&mut self, path: &Path) {
        let before = self.tabs.len();
        self.tabs.retain(|t| !t.path.starts_with(path));
        if self.tabs.len() != before {
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
        self.expanded.retain(|p| !p.starts_with(path));
        self.listings.clear();
    }
}

/// The boxes covering characters `lo..hi` of the text, one per line (the text is never wrapped).
/// The suggestion list under (or, near the bottom of the window, above) the caret.
fn paint_suggest(ctx: &egui::Context, s: &mut crate::complete::Suggest, caret: egui::Rect, p: &Palette) {
    const ROW: f32 = 22.0;
    const SHOWN: usize = 8;
    let shown = s.items.len().min(SHOWN);
    let first = (s.sel + 1).saturating_sub(SHOWN).min(s.items.len().saturating_sub(shown));
    let height = shown as f32 * ROW + 12.0;
    let below = caret.bottom() + 2.0;
    let y = if below + height > ctx.content_rect().bottom() && caret.top() - height > 0.0 { caret.top() - height - 2.0 } else { below };
    let mut rows = Vec::new();
    egui::Area::new(egui::Id::NULL.with("code_suggest")).order(egui::Order::Foreground).fixed_pos(egui::pos2(caret.left(), y)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(300.0);
            let font = egui::FontId::monospace(13.0);
            for (idx, item) in s.items.iter().enumerate().skip(first).take(shown) {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                if idx == s.sel {
                    ui.painter().rect_filled(rect, 4.0, p.accent.gamma_multiply(0.28));
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, p.bubble);
                }
                let mut job = egui::text::LayoutJob::default();
                for (i, ch) in item.label.chars().enumerate() {
                    let marked = item.marks.contains(&i);
                    job.append(&ch.to_string(), 0.0, egui::TextFormat { font_id: font.clone(), color: if marked { p.accent } else { p.text }, ..Default::default() });
                }
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.painter().galley(egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                let tag = match item.kind {
                    crate::complete::Kind::Keyword => tr("keyword"),
                    crate::complete::Kind::Word => tr("word"),
                };
                ui.painter().text(egui::pos2(rect.right() - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER, tag, egui::FontId::proportional(11.0), p.weak);
                rows.push((idx, rect));
            }
        });
    });
    s.rows = rows;
}

fn range_rects(galley: &egui::Galley, starts: &[usize], lo: usize, hi: usize, total: usize) -> Vec<egui::Rect> {
    if lo >= hi || starts.is_empty() {
        return Vec::new();
    }
    let line_of = |i: usize| starts.partition_point(|s| *s <= i).saturating_sub(1);
    let (l0, l1) = (line_of(lo), line_of(hi));
    let mut out = Vec::new();
    for l in l0..=l1.min(starts.len() - 1) {
        let a = if l == l0 { lo } else { starts[l] };
        let line_end = if l + 1 < starts.len() { starts[l + 1] - 1 } else { total };
        let b = if l == l1 { hi } else { line_end };
        let r0 = galley.pos_from_cursor(CCursor::new(a));
        let r1 = galley.pos_from_cursor(CCursor::new(b));
        let extra = if l < l1 { 6.0 } else { 0.0 };
        out.push(egui::Rect::from_min_max(egui::pos2(r0.min.x, r0.min.y), egui::pos2((r1.min.x + extra).max(r0.min.x + 1.0), r0.max.y)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seti_icons_by_name_and_suffix() {
        let g = |n: &str| seti_icon(n, true).0;
        assert_eq!(g("main.rs"), g("lib.RS"));
        assert_ne!(g("main.rs"), g("notes.unknownext"));
        assert_eq!(g("notes.unknownext"), g("no_extension"));
        assert_eq!(g("logo.svg"), g("a.b.svg"));
        assert_eq!(g(".gitignore"), g(".dockerignore"));
        assert_eq!(g("v9.png"), g("assets/icon.PNG".rsplit('/').next().unwrap()));
    }

    fn kinds(text: &str, lang: Lang) -> Vec<(&str, Kind)> {
        tokens(text, lang).into_iter().map(|(s, e, k)| (&text[s..e], k)).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("v9-code-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rust_comments_strings_numbers_keywords_and_types() {
        let src = "fn main() { // go\n    let s = \"a // b\"; let n = 42; let c = 'x'; let r: &'a Vec<u8>; }";
        let k = kinds(src, Lang::Rust);
        assert!(k.contains(&("fn", Kind::Keyword)));
        assert!(k.contains(&("// go", Kind::Comment)));
        assert!(k.contains(&("\"a // b\"", Kind::Str)), "a // inside a string is not a comment: {k:?}");
        assert!(k.contains(&("42", Kind::Number)));
        assert!(k.contains(&("'x'", Kind::Str)));
        assert!(!k.iter().any(|(t, _)| t.starts_with("'a")), "a lifetime is not a string: {k:?}");
        assert!(k.contains(&("Vec", Kind::Type)));
    }

    #[test]
    fn block_comments_and_unterminated_strings_stop_where_they_should() {
        let k = kinds("a /* x\ny */ b \"open\nnext", Lang::Script);
        assert!(k.contains(&("/* x\ny */", Kind::Comment)));
        assert!(k.contains(&("\"open", Kind::Str)), "a string ends at the line: {k:?}");
        let k = kinds("let url = \"http://x\"; // c", Lang::Rust);
        assert!(k.contains(&("// c", Kind::Comment)));
    }

    #[test]
    fn python_hash_comments_and_triple_quotes() {
        let k = kinds("x = 1  # one\ns = \"\"\"a\nb\"\"\"\nimport os", Lang::Python);
        assert!(k.contains(&("# one", Kind::Comment)));
        assert!(k.contains(&("\"\"\"a\nb\"\"\"", Kind::Str)));
        assert!(k.contains(&("import", Kind::Keyword)));
    }

    #[test]
    fn json_and_markdown() {
        let k = kinds("{\"a\": [1, true, null]}", Lang::Json);
        assert!(k.contains(&("\"a\"", Kind::Str)) && k.contains(&("1", Kind::Number)) && k.contains(&("true", Kind::Keyword)));
        let k = kinds("# Title\ntext `code` more\n```\nx # y\n```\n", Lang::Markdown);
        assert!(k.contains(&("# Title", Kind::Heading)));
        assert!(k.contains(&("`code`", Kind::Str)));
        assert!(k.contains(&("x # y", Kind::Str)), "inside a fence everything is code: {k:?}");
    }

    #[test]
    fn non_ascii_text_does_not_break_the_scanner() {
        let k = kinds("let 名字 = \"你好\"; // 注释 é", Lang::Rust);
        assert!(k.contains(&("\"你好\"", Kind::Str)));
        assert!(k.contains(&("// 注释 é", Kind::Comment)));
    }

    #[test]
    fn folders_come_first_and_names_sort_without_case() {
        let d = scratch("list");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join("b.txt"), "").unwrap();
        std::fs::write(d.join("A.txt"), "").unwrap();
        std::fs::write(d.join(".DS_Store"), "").unwrap();
        let names: Vec<String> = list_dir(&d).into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["src", "A.txt", "b.txt"]);
        assert!(list_dir(&d.join("missing")).is_empty());
    }

    #[test]
    fn files_open_edit_and_save_and_refusals_say_why() {
        let d = scratch("open");
        let f = d.join("a.rs");
        std::fs::write(&f, "fn a() {}\n").unwrap();
        let mut o = OpenFile::load(&f).unwrap();
        assert_eq!(o.lang, Lang::Rust);
        assert!(!o.dirty());
        o.text.push_str("fn b() {}\n");
        assert!(o.dirty());
        o.save().unwrap();
        assert!(!o.dirty());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn a() {}\nfn b() {}\n");
        std::fs::write(d.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(OpenFile::load(&d.join("bin.dat")).err().unwrap().contains("not a UTF-8"));
        assert!(OpenFile::load(&d.join("nope.txt")).is_err());
        let big = d.join("big.txt");
        std::fs::write(&big, vec![b'a'; (MAX_FILE + 1) as usize]).unwrap();
        assert!(OpenFile::load(&big).err().unwrap().contains("larger than"));
    }

    #[test]
    fn tabs_open_once_and_close() {
        let d = scratch("tabs");
        std::fs::write(d.join("a.txt"), "a").unwrap();
        std::fs::write(d.join("b.txt"), "b").unwrap();
        let mut v = CodeView::default();
        v.open(&d.join("a.txt"));
        v.open(&d.join("b.txt"));
        v.open(&d.join("a.txt"));
        assert_eq!((v.tabs.len(), v.active), (2, 0));
        v.close(0);
        assert_eq!((v.tabs.len(), v.active), (1, 0));
        v.open(&d.join("missing.txt"));
        assert!(v.notice.is_some());
        assert_eq!(v.tabs.len(), 1);
    }

    #[test]
    fn the_minimap_gets_a_block_per_word_with_its_colour() {
        let text = "fn a() { // hi\n    let x = 1;\n}";
        let runs = tokens(text, Lang::Rust);
        let b = minimap_blocks(text, &runs);
        assert_eq!(b[0], Block { line: 0, col: 0, len: 2, kind: Some(Kind::Keyword) });
        assert!(b.iter().any(|b| b.line == 0 && b.kind == Some(Kind::Comment)));
        let l = b.iter().find(|b| b.line == 1 && b.col == 4).unwrap();
        assert_eq!((l.len, l.kind), (3, Some(Kind::Keyword)));
        assert!(b.iter().any(|b| b.line == 2 && b.len == 1));
        assert!(minimap_blocks("", &[]).is_empty());
    }

    #[test]
    fn renaming_a_folder_moves_its_open_tabs_and_deleting_closes_them() {
        let d = scratch("ops");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/a.rs"), "a").unwrap();
        std::fs::write(d.join("keep.txt"), "k").unwrap();
        let mut v = CodeView::default();
        v.open(&d.join("src/a.rs"));
        v.open(&d.join("keep.txt"));
        v.expanded.insert(d.join("src"));
        v.begin(FileOp::Rename(d.join("src")));
        v.op_text = "lib".into();
        v.run_op(FileOp::Rename(d.join("src")));
        assert!(v.op.is_none() && v.op_error.is_none());
        assert_eq!(v.tabs[0].path, d.join("lib/a.rs"));
        assert!(v.expanded.contains(&d.join("lib")));
        assert!(d.join("lib/a.rs").is_file());
        // a name that exists is refused and the dialog stays
        v.begin(FileOp::NewFile(d.clone()));
        v.op_text = "keep.txt".into();
        v.run_op(FileOp::NewFile(d.clone()));
        assert!(v.op.is_some() && v.op_error.is_some());
        v.op_text = "new.rs".into();
        v.run_op(FileOp::NewFile(d.clone()));
        assert!(v.op.is_none());
        assert_eq!(v.tabs.last().unwrap().path, d.join("new.rs"), "a new file opens");
        v.run_op(FileOp::Delete(d.join("lib")));
        assert!(!d.join("lib").exists());
        assert!(v.tabs.iter().all(|t| !t.path.starts_with(d.join("lib"))));
        assert!(v.active < v.tabs.len());
    }
}

#[cfg(test)]
mod suggest_ui_tests {
    use super::*;

    /// Types into the real editor, frame by frame, and watches the suggestion list.
    #[test]
    fn typing_a_word_opens_the_list_and_tab_completes_it() {
        let dir = std::env::temp_dir().join(format!("v9-sugg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.php");
        std::fs::write(&f, "<?php\nfunction curl_setopt_all() {}\nfunction other() {\n    \n}\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&f);
        let ctx = egui::Context::default();
        let p = crate::theme::palette(true);
        let mut t = 0.0;
        let mut frame = |cv: &mut CodeView, events: Vec<egui::Event>| {
            t += 0.05;
            let mut input = egui::RawInput { events, time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 700.0))), ..Default::default() };
            input.focused = true;
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            out.textures_delta.clear();
        };
        frame(&mut cv, vec![]);
        frame(&mut cv, vec![]);
        // click in the empty indented line 4 to focus the text and put the caret there
        let click = egui::pos2(120.0, 105.0);
        let btn = |pressed| egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut cv, vec![egui::Event::PointerMoved(click)]);
        frame(&mut cv, vec![btn(true)]);
        frame(&mut cv, vec![btn(false)]);
        frame(&mut cv, vec![]);
        for ch in ["c", "u", "r", "l"] {
            frame(&mut cv, vec![egui::Event::Text(ch.into())]);
        }
        frame(&mut cv, vec![]);
        let open = cv.sugg.as_ref().map(|s| s.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>());
        assert!(open.as_ref().is_some_and(|l| l.contains(&"curl_setopt_all".to_string())), "text is {:?}, list {open:?}", cv.tabs[0].text);
        let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&mut cv, vec![tab]);
        assert!(cv.tabs[0].text.contains("    curl_setopt_all\n"), "{:?}", cv.tabs[0].text);
    }
    #[test]
    fn a_pause_asks_the_agent_and_its_answer_is_greyed_in_and_taken_with_tab() {
        let dir = std::env::temp_dir().join(format!("v9-ghost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("b.php");
        std::fs::write(&f, "<?php\n$a = 1;\n").unwrap();
        let mut cv = CodeView::default();
        cv.open(&f);
        cv.inline_on = true;
        let ctx = egui::Context::default();
        let p = crate::theme::palette(true);
        let mut t = 0.0;
        let mut frame = |cv: &mut CodeView, dt: f64, events: Vec<egui::Event>| {
            t += dt;
            let mut input = egui::RawInput { events, time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 700.0))), ..Default::default() };
            input.focused = true;
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            out.textures_delta.clear();
        };
        for _ in 0..2 {
            frame(&mut cv, 0.05, vec![]);
        }
        // click at the end of line 3 (empty), then type
        let click = egui::pos2(120.0, 85.0);
        let btn = |pressed| egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut cv, 0.05, vec![egui::Event::PointerMoved(click)]);
        frame(&mut cv, 0.05, vec![btn(true)]);
        frame(&mut cv, 0.05, vec![btn(false)]);
        frame(&mut cv, 0.05, vec![]);
        // typing alone does not ask: the user is still going
        frame(&mut cv, 0.1, vec![egui::Event::Text("q".into())]);
        frame(&mut cv, 0.1, vec![egui::Event::Text("u".into())]);
        assert!(cv.completion_req.is_none());
        // a pause does
        frame(&mut cv, 1.0, vec![]);
        let req = cv.completion_req.take().expect("a request after the pause");
        assert!(req.prefix.ends_with("$a = 1;\nqu") && req.name == "b.php", "{req:?}");
        // a stale answer is ignored
        cv.completion_arrived(req.id + 7, "zzz".into());
        assert!(cv.gh.ghost.is_none());
        cv.completion_arrived(req.id, "ux = 2;".into());
        frame(&mut cv, 0.05, vec![]);
        assert_eq!(cv.gh.ghost.as_ref().map(|g| g.text.as_str()), Some("ux = 2;"));
        // typing the next letters keeps it, shrinking
        frame(&mut cv, 0.05, vec![egui::Event::Text("u".into())]);
        assert_eq!(cv.gh.ghost.as_ref().map(|g| g.text.as_str()), Some("x = 2;"));
        let tab = egui::Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(&mut cv, 0.05, vec![tab]);
        assert!(cv.tabs[0].text.contains("quux = 2;"), "{:?}", cv.tabs[0].text);
        // taking it does not ask for another at once
        frame(&mut cv, 2.0, vec![]);
        assert!(cv.completion_req.is_none());
        // typing something else drops it
        cv.completion_arrived(99, "x".into());
        assert!(cv.gh.ghost.is_none());
    }
}

#[cfg(test)]
mod lang_tests {
    use super::*;

    #[test]
    fn java_and_php_are_recognised_and_coloured() {
        assert_eq!(Lang::of(Path::new("A.java")), Lang::Java);
        assert_eq!(Lang::of(Path::new("index.php")), Lang::Php);
        let src = "public class Foo { private int n = 3; // x\n  @Override String s = \"hi\"; }";
        let k: Vec<_> = tokens(src, Lang::Java).into_iter().map(|(s, e, k)| (&src[s..e], k)).collect();
        assert!(k.contains(&("public", Kind::Keyword)) && k.contains(&("int", Kind::Keyword)) && k.contains(&("Foo", Kind::Type)));
        assert!(k.contains(&("// x", Kind::Comment)) && k.contains(&("\"hi\"", Kind::Str)) && k.contains(&("3", Kind::Number)));
        let src = "<?php\n# note\n$class = 'x'; // y\nfunction f() { return $class; }\n";
        let k: Vec<_> = tokens(src, Lang::Php).into_iter().map(|(s, e, k)| (&src[s..e], k)).collect();
        assert!(k.contains(&("# note", Kind::Comment)) && k.contains(&("// y", Kind::Comment)));
        assert!(k.contains(&("function", Kind::Keyword)) && k.contains(&("return", Kind::Keyword)));
        assert!(!k.contains(&("class", Kind::Keyword)), "$class is a variable: {k:?}");
    }
}

#[test]
fn edit_and_save_in_markdown_preview() {
    let path = std::env::temp_dir().join(format!("v9-preview-{}.md", std::process::id()));
    std::fs::write(&path, "# 标题\n**内容**").unwrap();
    let mut cv = CodeView::default();
    cv.open(&path);
    let ctx = egui::Context::default();
    crate::ui::install_fonts(&ctx);
    let p = crate::theme::palette(true);
    for step in 0..3 {
        let mut input = egui::RawInput::default();
        if step == 2 { input.events.push(egui::Event::Text("新".into())); }
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                if step == 1 {
                    cv.select = Some((7, 7));
                    let id = ui.make_persistent_id(("code_edit", &path));
                    ui.memory_mut(|m| m.request_focus(id));
                }
                cv.editor(ui, &[], &p);
            });
        });
        out.textures_delta.clear();
    }
    assert!(cv.tabs[0].dirty());
    cv.save_active();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# 标题\n**新内容**");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn large_source_open() {
    let ctx = egui::Context::default();
    crate::ui::install_fonts(&ctx);
    let p = crate::theme::palette(true);
    for (ext, line) in [("rs", "let value = compute(42); // example"), ("json", "    \"name\": \"value\","), ("txt", "一段普通文本 with words")] {
        let path = std::env::temp_dir().join(format!("v9-open-{}.{ext}", std::process::id()));
        let text = if ext == "json" { format!("{{\n{}\"end\": true\n}}", format!("{line}\n").repeat(5000)) } else { format!("{line}\n").repeat(5000) };
        std::fs::write(&path, &text).unwrap();
        let mut cv = CodeView::default();
        let start = std::time::Instant::now();
        cv.open(&path);
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
            ..Default::default()
        }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
        });
        eprintln!("{ext} first frame {:?}", start.elapsed());
        out.textures_delta.clear();
        assert_eq!(cv.tabs[0].text, text);
        assert!(!cv.tabs[0].editor_active);
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text().contains(line) && t.galley.rows.len() < 100)));
        // Keep successive file clicks outside egui's double-click radius.
        let pos = egui::pos2(110., match ext { "rs" => 105., "json" => 147., _ => 189. });
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        for events in [vec![egui::Event::PointerMoved(pos), button(true)], vec![button(false)], vec![egui::Event::Text("新".into())]] {
            let started = std::time::Instant::now();
            let mut out = ctx.run_ui(egui::RawInput {
                events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
                ..Default::default()
            }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
            });
            eprintln!("{ext} interaction {:?}", started.elapsed());
            out.textures_delta.clear();
        }
        assert!(cv.tabs[0].editor_active);
        assert!(cv.tabs[0].text.find('新').is_some_and(|i| i > 0 && i < 500));
        assert_eq!(cv.tabs[0].text.replace('新', ""), text);
        cv.save_active();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cv.tabs[0].text);
        let mut undo = ctx.run_ui(egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Z, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND,
            }],
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 720.))),
            ..Default::default()
        }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| cv.editor(ui, &[], &p));
        });
        undo.textures_delta.clear();
        assert!(cv.tabs[0].text == text, "undo should restore the complete file");
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn viewport_keeps_global_positions_and_limits_meshes() {
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let font = egui::FontId::monospace(EDITOR_FONT);
        let width = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let viewport = egui::Rect::from_min_size(egui::pos2(width * 18000., 0.), egui::vec2(800., 600.));
        let text = format!("{}\n中文\n\n{}\n", "abc\n".repeat(900), "x".repeat(30000));
        let g = source_viewport(ui, &text, &[], 900..905, 3601, viewport, &font, Color32::WHITE, true);
        assert_eq!(g.text(), text);
        assert_eq!(g.end().index.0, text.chars().count());
        assert_eq!(g.rows[901].text(), "中文");
        assert_eq!(g.rows[903].glyphs.len(), 30000);
        assert!(g.num_vertices < 2000);
        let index = 3605 + 18020;
        let rect = g.pos_from_cursor(CCursor::new(index));
        assert!((rect.top() - 903. * EDITOR_LINE).abs() < 1.);
        assert_eq!(g.cursor_from_pos(rect.center().to_vec2()).index.0, index);
    });
    out.textures_delta.clear();
}

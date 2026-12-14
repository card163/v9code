//! Code mode: a file explorer for a project folder on this computer and a tabbed text editor
//! with line numbers and syntax colours.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::{self, text::LayoutJob, Color32, Key, Margin, Modifiers, RichText, TextFormat};

use crate::i18n::{tr, trf};
use crate::icons::{self, Icon};
use crate::theme::Palette;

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
    tokens_of: (usize, u64),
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
        Ok(OpenFile { path: path.to_path_buf(), lang: Lang::of(path), saved: text.clone(), text, tokens: Vec::new(), tokens_of: (usize::MAX, 0) })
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

    /// The colour runs of the text, worked out again only when the text changed.
    fn tokens(&mut self) -> &[(usize, usize, Kind)] {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.text.hash(&mut h);
        let key = (self.text.len(), h.finish());
        if self.tokens_of != key {
            self.tokens = if self.text.len() > MAX_HIGHLIGHT { Vec::new() } else { tokens(&self.text, self.lang) };
            self.tokens_of = key;
        }
        &self.tokens
    }
}

// ---------------------------------------------------------------- syntax colours

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Script, // JavaScript / TypeScript
    Python,
    CLike, // C, C++, Java, Go, Swift, Kotlin, C#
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
            "c" | "h" | "cc" | "cpp" | "hpp" | "java" | "go" | "swift" | "kt" | "cs" => Lang::CLike,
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
            Lang::Json => "JSON",
            Lang::Toml => "TOML",
            Lang::Yaml => "YAML",
            Lang::Markdown => "Markdown",
            Lang::Shell => "Shell",
            Lang::Web => "HTML / CSS",
            Lang::Plain => "Plain text",
        }
    }

    fn keywords(self) -> &'static [&'static str] {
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
            Lang::Json | Lang::Toml | Lang::Yaml => &["true", "false", "null"],
            Lang::Shell => &["case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in", "then", "while", "export", "local", "return"],
            Lang::Markdown | Lang::Web | Lang::Plain => &[],
        }
    }

    fn line_comment(self) -> Option<&'static str> {
        match self {
            Lang::Rust | Lang::Script | Lang::CLike => Some("//"),
            Lang::Python | Lang::Toml | Lang::Yaml | Lang::Shell => Some("#"),
            _ => None,
        }
    }

    fn block_comment(self) -> Option<(&'static str, &'static str)> {
        match self {
            Lang::Rust | Lang::Script | Lang::CLike => Some(("/*", "*/")),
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
        if let Some(lc) = lang.line_comment() {
            // `#` starts a comment only at a word boundary in shell, and `//` is not one in a URL
            if starts(i, lc) && !(lc == "//" && i > 0 && b[i - 1] == b':') {
                let end = text[i..].find('\n').map(|e| i + e).unwrap_or(b.len());
                out.push((i, end, Kind::Comment));
                i = end;
                continue;
            }
        }
        match c {
            b'"' | b'`' | b'\'' => {
                if lang == Lang::Python && (starts(i, "\"\"\"") || starts(i, "'''")) {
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
                while j < b.len() && b[j] != c && (b[j] != b'\n' || c == b'`') {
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
                if lang.keywords().contains(&word) {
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

fn kind_color(kind: Kind, dark: bool) -> Color32 {
    match (kind, dark) {
        (Kind::Comment, false) => Color32::from_rgb(0x6e, 0x7a, 0x8a),
        (Kind::Comment, true) => Color32::from_rgb(0x7f, 0x8b, 0x9d),
        (Kind::Str, false) => Color32::from_rgb(0x0a, 0x7d, 0x4b),
        (Kind::Str, true) => Color32::from_rgb(0x8c, 0xd1, 0x9a),
        (Kind::Number, false) => Color32::from_rgb(0xb4, 0x5a, 0x00),
        (Kind::Number, true) => Color32::from_rgb(0xe8, 0xb0, 0x6a),
        (Kind::Keyword, false) => Color32::from_rgb(0x8a, 0x2b, 0xb8),
        (Kind::Keyword, true) => Color32::from_rgb(0xc7, 0x92, 0xea),
        (Kind::Type, false) => Color32::from_rgb(0x1f, 0x5f, 0xbf),
        (Kind::Type, true) => Color32::from_rgb(0x7f, 0xb4, 0xff),
        (Kind::Heading, false) => Color32::from_rgb(0x1f, 0x5f, 0xbf),
        (Kind::Heading, true) => Color32::from_rgb(0x7f, 0xb4, 0xff),
    }
}

/// The text as a layout job: plain between the coloured runs, never wrapped.
fn layout_job(text: &str, runs: &[(usize, usize, Kind)], font: &egui::FontId, plain: Color32, dark: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let fmt = |color| TextFormat { font_id: font.clone(), color, ..Default::default() };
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
    listings: HashMap<PathBuf, Vec<Entry>>,
    pub tabs: Vec<OpenFile>,
    pub active: usize,
    /// A tab with unsaved changes that the user is closing.
    closing: Option<usize>,
    pub notice: Option<String>,
    /// Cursor position of the active file, for the status bar.
    cursor: (usize, usize),
}

impl CodeView {
    pub fn open(&mut self, path: &Path) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            return;
        }
        match OpenFile::load(path) {
            Ok(f) => {
                self.tabs.push(f);
                self.active = self.tabs.len() - 1;
                self.notice = None;
            }
            Err(e) => self.notice = Some(e),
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

    /// The explorer: the folder tree of `root`, rows that open files.
    pub fn explorer(&mut self, ui: &mut egui::Ui, root: &Path, p: &Palette) {
        let active = self.tabs.get(self.active).map(|t| t.path.clone());
        let mut open: Option<PathBuf> = None;
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            self.tree(ui, root, 0, &active, &mut open, p);
        });
        if let Some(path) = open {
            self.open(&path);
        }
    }

    fn tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize, active: &Option<PathBuf>, open: &mut Option<PathBuf>, p: &Palette) {
        let entries = self.listings.entry(dir.to_path_buf()).or_insert_with(|| list_dir(dir)).clone();
        for e in entries {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 26.0), egui::Sense::click());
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
                icons::paint(ui.painter(), if open_dir { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(x + 6.0, rect.center().y), egui::vec2(12.0, 12.0)), p.weak);
            }
            icons::paint(ui.painter(), if e.dir { Icon::Folder } else { Icon::File }, egui::Rect::from_center_size(egui::pos2(x + 26.0, rect.center().y), egui::vec2(15.0, 15.0)), if e.dir { p.accent } else { p.weak });
            ui.painter().text(egui::pos2(x + 40.0, rect.center().y), egui::Align2::LEFT_CENTER, &e.name, egui::TextStyle::Body.resolve(ui.style()), p.text);
            if resp.clicked() {
                if e.dir {
                    if !self.expanded.remove(&e.path) {
                        self.expanded.insert(e.path.clone());
                    }
                } else {
                    *open = Some(e.path.clone());
                }
            }
            if e.dir && self.expanded.contains(&e.path) {
                self.tree(ui, &e.path, depth + 1, active, open, p);
            }
        }
    }

    /// The editor: tabs, the path of the file, its text with line numbers, a status line.
    pub fn editor(&mut self, ui: &mut egui::Ui, root: Option<&Path>, p: &Palette) {
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save_active();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W)) && !self.tabs.is_empty() {
            let i = self.active;
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
        // tabs
        let mut switch = None;
        let mut close = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            egui::ScrollArea::horizontal().id_salt("code_tabs").auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, t) in self.tabs.iter().enumerate() {
                        let title = if t.dirty() { format!("● {}", t.name()) } else { t.name() };
                        let galley = ui.painter().layout_no_wrap(title, egui::TextStyle::Body.resolve(ui.style()), if i == self.active { p.text } else { p.weak });
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 44.0, 30.0), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t.path.display().to_string());
                        if i == self.active {
                            ui.painter().rect_filled(rect, 8.0, p.card);
                            ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 8.0, p.bubble);
                        }
                        ui.painter().galley(egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                        let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(18.0, 18.0));
                        let xr = ui.interact(x, resp.id.with("x"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if xr.hovered() {
                            ui.painter().rect_filled(x, 5.0, p.line);
                        }
                        icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), p.weak);
                        if xr.clicked() {
                            close = Some(i);
                        } else if resp.clicked() {
                            switch = Some(i);
                        }
                    }
                });
            });
        });
        if let Some(i) = switch {
            self.active = i;
        }
        if let Some(i) = close {
            if self.tabs[i].dirty() {
                self.closing = Some(i);
            } else {
                self.close(i);
            }
        }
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
        let Some(file) = self.tabs.get_mut(self.active) else {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() / 3.0).max(20.0));
                ui.label(RichText::new(tr("Open a file from the explorer")).color(p.weak).size(16.0));
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Cmd+S saves")).color(p.weak).small());
            });
            return;
        };
        // path under the tabs: project-relative, split into its parts
        let rel = root.and_then(|r| file.path.strip_prefix(r).ok()).unwrap_or(&file.path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "  ›  ");
        ui.add_space(2.0);
        ui.label(RichText::new(rel).small().color(p.weak));
        ui.add_space(4.0);

        let dark = ui.visuals().dark_mode;
        let font = egui::FontId::monospace(13.5);
        let (cursor_ln, cursor_col) = (self.cursor.0.max(1), self.cursor.1.max(1));
        // status line first, so the text gets what is left
        egui::Panel::bottom("code_status").show_separator_line(false).frame(egui::Frame::new().inner_margin(Margin { left: 4, right: 4, top: 4, bottom: 0 })).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(trf("Ln {}, Col {}", &[&cursor_ln.to_string(), &cursor_col.to_string()])).small().color(p.weak));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}   UTF-8   {}", file.lang.label(), if file.text.contains("\r\n") { "CRLF" } else { "LF" })).small().color(p.weak));
                });
            });
        });

        let lines = file.text.bytes().filter(|b| *b == b'\n').count() + 1;
        let digits = lines.to_string().len().max(2);
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let gutter_w = char_w * digits as f32 + 20.0;
        let runs: Vec<(usize, usize, Kind)> = file.tokens().to_vec();
        let plain = p.text;
        let mut new_cursor = None;
        egui::ScrollArea::both().id_salt("code_text").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // line numbers: one monospace row per line, as high as the text rows
                let numbers: String = (1..=lines).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
                ui.allocate_ui_with_layout(egui::vec2(gutter_w, 0.0), egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.set_width(gutter_w);
                    ui.add(egui::Label::new(RichText::new(numbers).font(font.clone()).color(p.weak)).selectable(false));
                });
                ui.add_space(8.0);
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    let job = layout_job(text.as_str(), &runs, &font, plain, dark);
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let out = egui::TextEdit::multiline(&mut file.text).font(font.clone()).code_editor().frame(egui::Frame::NONE).margin(Margin::ZERO).desired_width(f32::INFINITY).desired_rows(1).layouter(&mut layouter).show(ui);
                if let Some(range) = out.cursor_range {
                    let c = range.primary.index.0;
                    let before: String = file.text.chars().take(c).collect();
                    let ln = before.matches('\n').count() + 1;
                    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
                    new_cursor = Some((ln, col));
                }
            });
        });
        if let Some(c) = new_cursor {
            self.cursor = c;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let k = kinds("a /* x\ny */ b \"open\nnext", Lang::Rust);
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
}

//! An open file: its text, edit state, highlighting cache and the minimap blocks.

use super::*;

/// A file open in a tab.
pub struct OpenFile {
    pub path: PathBuf,
    pub text: String,
    /// What is on disk, to tell whether the tab has unsaved changes.
    pub saved: String,
    pub lang: Lang,
    pub(super) tokens: Vec<(usize, usize, Kind)>,
    pub(super) blocks: Vec<Block>,
    /// The blocks sticky scroll pins; empty for files too large to scan.
    pub(super) scopes: Scopes,
    /// The line (from 0) the caret was last on, for the breadcrumbs.
    pub(super) caret_line: usize,
    /// The named blocks (classes, functions, headings) the breadcrumbs show.
    pub(super) symbols: Symbols,
    /// What the file declares, as the text in the editor says (see `defs`).
    pub(super) defs: Vec<std::sync::Arc<Def>>,
    /// The blocks folded shut, and how many lines the file had when they were last put right.
    pub(super) folds: Folds,
    pub(super) fold_lines: usize,
    /// The folds of the remembered file were put back, and the folds as last written to the memory.
    pub(super) folds_restored: bool,
    /// The caret as a character offset, last seen; and where to put it when the tab is first shown.
    pub caret_at: usize,
    /// The other end of the selection (the same as `caret_at` when nothing is selected).
    pub anchor_at: usize,
    pub(super) restore_caret: Option<usize>,
    /// The file as git has it, and what differs from it in the text (see `gitdiff`).
    pub(super) base: Option<String>,
    pub(super) base_pending: Option<std::sync::mpsc::Receiver<Option<String>>>,
    /// When git was last asked (egui time), and the version of `base` that `changes` was made with.
    pub(super) base_asked: f64,
    pub(super) base_version: u64,
    pub(super) changes: Vec<gitdiff::Mark>,
    pub(super) changes_of: Option<((usize, u64), u64)>,
    /// What the file on disk looked like when it was read or written (its time and size).
    pub(super) disk: Option<super::watch::Stamp>,
    /// The file changed on disk while the tab holds changes of its own.
    pub(super) external: bool,
    /// The file is gone from disk, and the tab was told so (`deleted_ack`: and the user has answered).
    pub(super) deleted: bool,
    pub(super) deleted_ack: bool,
    /// How far the text was scrolled when last seen, and where to scroll it when the tab is first shown.
    pub scroll_y: f32,
    pub(super) restore_scroll: Option<f32>,
    /// Whether the colours in `tokens` have the bracket colours.
    pub(super) coloured_brackets: bool,
    pub(super) folds_seen: Folds,
    /// The bracket pairs, for the box round the pair at the caret.
    pub(super) brackets: Brackets,
    /// The indentation of every line, for the guides.
    pub(super) indents: Indents,
    pub diags: Vec<crate::check::Diag>,
    pub(super) tokens_of: (usize, u64),
    pub(super) markdown_mode: MarkdownMode,
    pub(super) line_bytes: Vec<usize>,
    pub(super) max_columns: usize,
    pub(super) editor_active: bool,
    pub(super) pending: Option<((usize, u64), std::sync::mpsc::Receiver<Analysis>)>,
}

pub(super) struct Analysis {
    pub(super) runs: Vec<(usize, usize, Kind)>,
    pub(super) blocks: Vec<Block>,
    pub(super) scopes: Scopes,
    pub(super) symbols: Symbols,
    pub(super) defs: Vec<Def>,
    pub(super) brackets: Brackets,
    pub(super) diags: Vec<crate::check::Diag>,
}

#[cfg(test)]
pub(super) fn analyze(text: &str, lang: Lang) -> Analysis {
    analyze_with(text, lang, true)
}

/// `bracket_colours` off leaves the brackets in the plain colour (the pairs are still found).
pub(super) fn analyze_with(text: &str, lang: Lang, bracket_colours: bool) -> Analysis {
    let (runs, diags, scopes, brackets) = if text.len() <= MAX_HIGHLIGHT {
        let plain = tokens(text, lang);
        let diags = crate::check::check(text, lang, &plain);
        let scopes = Scopes::compute(text, lang, &plain);
        let brackets = Brackets::compute(text, lang, &plain);
        (decorate(text, lang, if bracket_colours { brackets.colour(plain) } else { plain }), diags, scopes, brackets)
    } else {
        (Vec::new(), Vec::new(), Scopes::default(), Brackets::default())
    };
    let symbols = Symbols::compute(text, lang, &scopes);
    let blocks = minimap_blocks(text, &runs);
    let defs = file_defs(Path::new(""), text, lang, &symbols);
    Analysis { runs, blocks, scopes, symbols, defs, brackets, diags }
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
        Ok(OpenFile { pending: None, line_bytes: Vec::new(), max_columns: 0, editor_active: false, markdown_mode: MarkdownMode::Preview, path: path.to_path_buf(), lang: Lang::of(path), saved: text.clone(), text, tokens: Vec::new(), blocks: Vec::new(), scopes: Scopes::default(), caret_line: 0, symbols: Symbols::default(), defs: Vec::new(), brackets: Brackets::default(), folds: Folds::default(), fold_lines: 0, folds_restored: false, caret_at: 0, anchor_at: 0, restore_caret: None, base: None, base_pending: None, base_asked: f64::NEG_INFINITY, base_version: 0, changes: Vec::new(), changes_of: None, disk: super::watch::stamp(path), external: false, deleted: false, deleted_ack: false, scroll_y: 0.0, restore_scroll: None, coloured_brackets: true, folds_seen: Folds::default(), indents: Indents::default(), diags: Vec::new(), tokens_of: (usize::MAX, 0) })
    }

    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    pub fn save(&mut self) -> Result<(), String> {
        std::fs::write(&self.path, &self.text).map_err(|e| e.to_string())?;
        self.saved = self.text.clone();
        // what is on disk is ours now
        self.disk = super::watch::stamp(&self.path);
        (self.external, self.deleted, self.deleted_ack) = (false, false, false);
        Ok(())
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    // Build line offsets and syntax data once per revision, shared by the gutter,
    // visible source, minimap and diagnostics.
    /// Keeps `changes` (the lines that differ from git) up to date: asks git for its copy in the
    /// background now and then, and compares when the text or that copy is new.
    pub(super) fn update_changes(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some(rx) = &self.base_pending {
            match rx.try_recv() {
                Ok(base) => {
                    self.base_pending = None;
                    if base != self.base {
                        self.base = base;
                        self.base_version += 1;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => self.base_pending = None,
            }
        }
        // a file git knows is asked again every few seconds (a commit or a stage changes it), one it does not rarely
        let every = if self.base.is_some() { 5.0 } else { 20.0 };
        if self.base_pending.is_none() && now - self.base_asked >= every {
            self.base_asked = now;
            let (tx, rx) = std::sync::mpsc::channel();
            let (path, repaint) = (self.path.clone(), ctx.clone());
            if std::thread::Builder::new().name("git-base".into()).spawn(move || {
                if tx.send(crate::scm::index_text(&path)).is_ok() {
                    repaint.request_repaint();
                }
            }).is_ok() {
                self.base_pending = Some(rx);
            }
        }
        if self.text.len() > 600_000 {
            self.changes.clear();
            return;
        }
        let key = (self.tokens_of, self.base_version);
        if self.changes_of != Some(key) {
            self.changes_of = Some(key);
            self.changes = self.base.as_deref().map(|b| gitdiff::diff(b, &self.text)).unwrap_or_default();
        }
    }

    pub(super) fn refresh(&mut self, ctx: &egui::Context, bracket_colours: bool) {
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
            self.indents = Indents::compute(&self.text);
            self.tokens_of = key;
            self.diags.clear();
        } else if self.pending.is_none() && self.coloured_brackets == bracket_colours {
            return;
        }
        if self.coloured_brackets != bracket_colours {
            self.pending = None;
        }
        // One scan at a time per tab. If typing overtakes it, skip intermediate
        // revisions and immediately schedule the most recent buffer.
        if let Some((revision, rx)) = &self.pending {
            match rx.try_recv() {
                Ok(result) if *revision == key => {
                    self.pending = None;
                    self.tokens = result.runs;
                    self.blocks = result.blocks;
                    self.scopes = result.scopes;
                    self.symbols = result.symbols;
                    self.take_defs(result.defs);
                    self.brackets = result.brackets;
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
                if tx.send(analyze_with(&text, lang, bracket_colours)).is_ok() {
                    repaint.request_repaint();
                }
            }).is_ok() {
                self.pending = Some((key, rx));
                self.coloured_brackets = bracket_colours;
                // Colour the first screen while the whole-file scan runs.
                let end = self.line_bytes.get(96).copied().unwrap_or(self.text.len());
                if self.tokens.is_empty() && end <= 16_384 && self.text.len() <= MAX_HIGHLIGHT {
                    self.tokens = tokens(&self.text[..end], self.lang);
                }
                return;
            }
        }
        self.coloured_brackets = bracket_colours;
        let analysis = analyze_with(&self.text, self.lang, bracket_colours);
        self.tokens = analysis.runs;
        self.blocks = analysis.blocks;
        self.scopes = analysis.scopes;
        self.symbols = analysis.symbols;
        self.take_defs(analysis.defs);
        self.brackets = analysis.brackets;
        self.diags = analysis.diags;
    }

    /// Keeps the declarations of an analysis, which does not know the path of the file.
    fn take_defs(&mut self, defs: Vec<Def>) {
        self.defs = defs.into_iter().map(|mut d| {
            d.path = self.path.clone();
            std::sync::Arc::new(d)
        }).collect();
    }
}

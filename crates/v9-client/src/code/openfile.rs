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
    pub(super) diags: Vec<crate::check::Diag>,
}

pub(super) fn analyze(text: &str, lang: Lang) -> Analysis {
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
    pub(super) fn refresh(&mut self, ctx: &egui::Context) {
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

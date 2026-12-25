//! Code mode: a file explorer for a project folder on this computer and a tabbed text editor
//! with line numbers and syntax colours.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::edit::{self, Edit, Sel};
use eframe::egui::{self, text::{CCursor, CCursorRange, LayoutJob}, Color32, Key, Margin, Modifiers, RichText, TextFormat};

use crate::i18n::{tr, trf};
use crate::model::EditorOpts;
use crate::icons::{self, Icon};
use crate::theme::Palette;

mod brackets;
mod builtins;
mod defs;
mod editor;
mod explorer;
mod fileops;
mod folds;
mod follow;
mod fonts;
mod gitdiff;
mod files;
mod lang;
mod openfile;
mod peek;
mod render;
mod scopes;
mod search;
mod searchview;
mod symbols;
mod tabs;
mod watch;
#[cfg(test)]
mod tests;

pub use self::{files::*, fonts::*, lang::*, openfile::*};
pub use self::render::{line_for, set_custom_family, set_editor_metrics, DEFAULT_FONT_SIZE, EDITOR_FAMILY};
#[allow(unused_imports)]
use self::render::*;
#[allow(unused_imports)]
use self::scopes::*;
#[allow(unused_imports)]
use self::brackets::*;
#[allow(unused_imports)]
use self::folds::*;
#[allow(unused_imports)]
use self::symbols::*;
#[allow(unused_imports)]
use self::builtins::*;
#[allow(unused_imports)]
use self::defs::*;
#[allow(unused_imports)]
use self::follow::*;
#[allow(unused_imports)]
use self::peek::*;

#[derive(Clone, Copy, PartialEq)]
enum MarkdownMode { Preview, Inline, Source }

/// Files above this size are not opened (the editor holds the whole text).
pub const MAX_FILE: u64 = 2 << 20;
/// Files above this many bytes open without colours.
const MAX_HIGHLIGHT: usize = 2_200_000;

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
    /// A file the explorer was asked to show: its folders open, the row selected and scrolled to.
    reveal: Option<PathBuf>,
    reveal_scroll: bool,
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
    /// Selected text the user sent to the chat from the editor's menu; the window takes it.
    pub to_chat: Option<ToChat>,
    /// The selection when the editor's right-click menu opened (character offsets).
    menu_sel: (usize, usize),
    /// The selection of the last frame without a right-press.
    last_sel: (usize, usize),
    /// The folds remembered per file path (see `State::code_folds`), and whether they changed since the window last took them.
    pub fold_memory: Vec<(String, Vec<(u32, u64)>)>,
    pub fold_memory_dirty: bool,
    /// The project search of the sidebar, and a request to give the text the keyboard (after a hit was opened).
    search: searchview::SearchPanel,
    focus_text: bool,
    /// When Cmd+K was pressed (egui time): the first key of a chord, waiting for its second.
    chord: Option<f64>,
    /// The lines of the matches of the search (for the ruler), with the key they were found for.
    match_lines: (u64, Vec<u32>),
    /// When the disk was last looked at, and the folders whose listings are kept (see `watch`).
    watch: watch::Watch,
    /// What the editor shows (set from Settings by the window).
    pub opts: crate::model::EditorOpts,
    /// Lines whose blocks the screenshot demo folds as soon as the file is analysed.
    demo_folds: Vec<usize>,
    /// What the project declares, for going to the definition of a name (see `defs` and `peek`).
    defs: DefsState,
    /// The pointer on names, the card and list of declarations, and the history of jumps.
    track: Track,
}

/// A piece of a file the user sent to the chat from the editor's menu.
#[derive(Debug, Clone, PartialEq)]
pub struct ToChat {
    pub path: PathBuf,
    pub name: String,
    pub lang: String,
    /// The lines it covers, from 1, both included.
    pub first: usize,
    pub last: usize,
    pub text: String,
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
    GoTo,
    Peek,
    Usages,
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

    /// The open files with their carets, for the next run (see `State::code_tabs`).
    pub fn tab_memory(&self) -> Vec<(String, usize)> {
        self.tabs.iter().map(|t| (t.path.to_string_lossy().into_owned(), t.caret_at)).collect()
    }

    /// How far each open file is scrolled, in the order of `tab_memory`.
    pub fn scroll_memory(&self) -> Vec<f32> {
        self.tabs.iter().map(|t| t.scroll_y).collect()
    }

    /// Opens the files of the last run again (those that are still there, as they are on disk),
    /// each with its caret and scroll (`scrolls` goes with `tabs`), and brings `active` forward when
    /// `front` says a file was showing.
    pub fn restore_tabs(&mut self, tabs: &[(String, usize)], scrolls: &[f32], active: usize, front: bool) {
        for (k, (path, at)) in tabs.iter().enumerate() {
            let path = Path::new(path);
            if self.tabs.iter().any(|t| t.path == path) {
                continue;
            }
            if let Ok(mut f) = OpenFile::load(path) {
                f.caret_at = *at;
                f.restore_caret = (*at > 0).then_some(*at);
                f.scroll_y = scrolls.get(k).copied().unwrap_or(0.0);
                f.restore_scroll = (f.scroll_y > 0.0).then_some(f.scroll_y);
                self.tabs.push(f);
            }
        }
        // `active` counts the saved list, from which files that are gone were skipped
        let front_path = tabs.get(active).map(|t| PathBuf::from(&t.0));
        self.active = front_path.and_then(|p| self.tabs.iter().position(|t| t.path == p)).unwrap_or(0);
        self.file_front = front && !self.tabs.is_empty();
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

    /// Developer aid for screenshots: folds the blocks that open on these lines (from 1) once the file is analysed.
    pub fn demo_fold(&mut self, lines: &[usize]) {
        self.demo_folds = lines.iter().map(|l| l.saturating_sub(1)).collect();
    }

    /// Developer aid for screenshots: the search panel open on `query` (with the replace row when `with` is given).
    pub fn demo_search(&mut self, query: &str, with: Option<&str>) {
        self.search.open = true;
        self.search.q.text = query.to_string();
        self.search.due = Some(0.0);
        if let Some(w) = with {
            self.search.show_replace = true;
            self.search.replace = w.to_string();
        }
    }

    /// Developer aid for screenshots: sends the lines `first..=last` (from 1) of the first open file to the chat.
    pub fn demo_to_chat(&mut self, first: usize, last: usize) {
        let Some(f) = self.tabs.first() else { return };
        let text: Vec<&str> = f.text.lines().skip(first.saturating_sub(1)).take(last + 1 - first).collect();
        self.to_chat = Some(ToChat { path: f.path.clone(), name: f.name(), lang: f.lang.label().to_string(), first, last, text: text.join("\n") });
    }

    /// Developer aid for screenshots: puts the caret at character offset `at`.
    pub fn demo_caret(&mut self, at: usize) {
        self.select = Some((at, at));
    }

    /// Developer aid for screenshots: scrolls the open file so that `line` (from 1) is at the top.
    pub fn demo_scroll(&mut self, line: usize) {
        self.scroll_to = Some(line.saturating_sub(1) as f32 * editor_line());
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

    /// Reads the file's tab again from the disk. Not when it has unsaved changes (they would be lost).
    pub fn reload(&mut self, path: &Path) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.path == path) else { return false };
        if self.tabs[i].dirty() {
            return false;
        }
        match OpenFile::load(path) {
            Ok(f) => {
                self.tabs[i] = f;
                true
            }
            Err(e) => {
                self.notice = Some(e);
                false
            }
        }
    }

    /// Whether the file's tab has changes that are not saved.
    pub fn is_dirty(&self, path: &Path) -> bool {
        self.tabs.iter().any(|t| t.path == path && t.dirty())
    }

    /// Opens the folders above `path` in the explorer and selects it there.
    pub fn reveal(&mut self, path: &Path) {
        self.reveal_in_tree(path);
        self.file_front = false;
    }

    /// [`CodeView::reveal`] that leaves the open file in front.
    fn reveal_in_tree(&mut self, path: &Path) {
        let mut up = path.parent();
        while let Some(dir) = up {
            self.expanded.insert(dir.to_path_buf());
            self.collapsed_roots.remove(dir);
            up = dir.parent();
        }
        self.reveal = Some(path.to_path_buf());
        self.reveal_scroll = true;
    }

    pub fn refresh(&mut self) {
        self.listings.clear();
        self.defs.stale = true;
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
                Ok(()) => {
                    self.notice = None;
                    self.defs.stale = true;
                }
                Err(e) => self.notice = Some(trf("Could not save {}: {}", &[&f.name(), &e])),
            }
        }
    }
}

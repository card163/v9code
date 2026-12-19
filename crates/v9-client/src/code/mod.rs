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

mod editor;
mod explorer;
mod fileops;
mod files;
mod lang;
mod openfile;
mod render;
mod tabs;
#[cfg(test)]
mod tests;

pub use self::{files::*, lang::*, openfile::*};
#[allow(unused_imports)]
use self::render::*;

#[derive(Clone, Copy, PartialEq)]
enum MarkdownMode { Preview, Inline, Source }

/// Files above this size are not opened (the editor holds the whole text).
pub const MAX_FILE: u64 = 2 << 20;
/// Files above this many bytes open without colours.
const MAX_HIGHLIGHT: usize = 400_000;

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
}

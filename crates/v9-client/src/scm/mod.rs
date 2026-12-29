//! Source control: the git state of a project's folders, and a panel to stage, commit, branch,
//! stash, resolve conflicts, sync and publish. Git itself does the work: every operation is a
//! `git` (or `gh`) command. A project with several folders gets one view per folder.

use crate::ui::BoldText;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::diffview::{parse_patch, FileDiff, Kind};
use crate::i18n::{tr, trf};
use crate::icons::{self, Icon};
use crate::theme::Palette;

pub(crate) mod agent;
mod cmd;
mod deco;
mod dialogs;
mod repo;
mod status;
mod view;

pub(crate) use self::view::selector_row;

/// Keep the full-width floating scrollbar and a gap outside the Git controls.
pub(crate) fn sidebar_scroll_margin(ui: &egui::Ui) -> egui::Margin {
    let scroll = ui.spacing().scroll;
    egui::Margin { right: (scroll.bar_width + scroll.bar_outer_margin + 4.0).ceil() as i8, ..egui::Margin::ZERO }
}
/// The text of the file as git has it in the index (what was staged last, else the last commit), for
/// the margin of the editor. None for a file git does not know, or when there is no git here.
pub fn index_text(path: &Path) -> Option<String> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let out = cmd::raw(dir, "git", &["show", &format!(":./{name}")]).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

#[cfg(test)]
mod tests;

pub use self::{deco::*, status::*};
use self::cmd::*;
use crate::theme::Tip;

struct Job {
    rx: Receiver<Result<String, String>>,
    label: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommitMode {
    Commit,
    Amend,
    Push,
    Sync,
}

struct Publish {
    name: String,
    private: bool,
}

/// Something that needs a yes first.
#[derive(Clone)]
enum Confirm {
    Discard(String),
    DropStash(String),
    AbortMerge,
    AbortRebase,
    /// A branch to delete, and whether to force it (it is not merged).
    DeleteBranch(String, bool),
}

/// The source control state of one folder.
pub struct RepoView {
    idx: usize,
    dir: PathBuf,
    pub repo: Repo,
    message: String,
    /// The last failure, shown under the commit box.
    notice: Option<String>,
    /// The change whose diff the centre shows, and whether it is the staged one.
    selected: Option<(String, bool)>,
    diff: Option<FileDiff>,
    picked_change: bool,
    log: Vec<Commit>,
    last: Option<Instant>,
    force: bool,
    job: Option<Job>,
    publish: Option<Publish>,
    confirm: Option<Confirm>,
    new_branch: Option<String>,
    open: bool,
    conflicts_open: bool,
    staged_open: bool,
    changes_open: bool,
    stash_open: bool,
    history_open: bool,
    /// A file the user asked to open in the editor.
    open_request: Option<PathBuf>,
    decos: Decos,
}


/// How many files have changes in the repositories of these folders (a repository counts once, however
/// many of the folders are in it; a folder that is not a repository counts none). Runs git: not for the UI thread.
pub fn count_changes(dirs: &[PathBuf]) -> usize {
    let mut roots: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if let Ok(top) = git(d, &["rev-parse", "--show-toplevel"]) {
            let top = PathBuf::from(top.trim());
            if !roots.contains(&top) {
                roots.push(top);
            }
        }
    }
    roots.iter().map(|r| parse_status(&git(r, &["status", "--porcelain=v1", "-b", "-z", "--untracked-files=all"]).unwrap_or_default()).4.len()).sum()
}

/// The source control of a project: one view for each of its folders.
#[derive(Default)]
pub struct Scm {
    dirs: Vec<PathBuf>,
    views: Vec<RepoView>,
    /// The folder whose history shows (with several folders).
    active: usize,
    /// A file the user asked to open in the editor.
    pub open_request: Option<PathBuf>,
}

impl Scm {
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        if self.dirs != dirs {
            self.views = dirs.iter().cloned().enumerate().map(|(i, d)| RepoView::new(i, d)).collect();
            self.dirs = dirs;
            self.active = 0;
        }
    }

    /// Whether a change is chosen, so that its diff has something to show.
    pub fn has_selection(&self) -> bool {
        self.views.iter().any(|v| v.selected.is_some())
    }

    pub fn clear_selection(&mut self) {
        for v in &mut self.views {
            v.clear_selection();
        }
    }

    /// The number of files with changes, over all folders.
    pub fn change_count(&self) -> usize {
        self.views.iter().filter_map(|v| v.info()).map(|i| i.changes.len()).sum()
    }

    /// The branch the first folder is on, when it is a repository.
    pub fn branch(&self) -> Option<String> {
        self.views.iter().find_map(|v| v.info()).map(|i| i.branch.clone()).filter(|b| !b.is_empty())
    }

    /// Keeps the git state fresh while only the explorer is on screen.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for v in &mut self.views {
            v.poll(ctx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
    }

    /// The git mark of a path in the explorer, if its folder is a repository that has one.
    pub fn decoration(&self, path: &Path, dir: bool) -> Option<(Deco, Option<char>)> {
        self.views.iter().find(|v| path.starts_with(&v.dir)).and_then(|v| v.decos.get(path, dir))
    }

    pub fn refresh(&mut self) {
        for v in &mut self.views {
            v.force = true;
        }
    }

    /// Left: the folders' repositories and their changes.
    pub fn sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        for v in &mut self.views {
            v.poll(&ctx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        let many = self.views.len() > 1;
        let active = self.active.min(self.views.len().saturating_sub(1));
        let mut pick = None;
        let mut picked_change = None;
        let margin = sidebar_scroll_margin(ui);
        egui::ScrollArea::vertical().auto_shrink([false, false]).content_margin(margin).show(ui, |ui| {
            let mut clip = ui.clip_rect();
            clip.max.x = clip.max.x.min(ui.max_rect().right());
            ui.set_clip_rect(clip);
            let style = ui.style_mut();
            for text in [egui::TextStyle::Body, egui::TextStyle::Button] {
                style.text_styles.insert(text, egui::FontId::proportional(14.0));
            }
            style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
            style.spacing.item_spacing.y = 4.0;
            style.visuals.widgets.hovered.expansion = 0.0;
            style.visuals.widgets.active.expansion = 0.0;
            if many {
                // the repositories: a row each, the chosen one owns the history below
                ui.label(RichText::new(tr("Repositories")).small().bold().color(p.weak));
                for (i, v) in self.views.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(v.dir.display().to_string());
                    if i == active {
                        ui.painter().rect_filled(rect, 6.0, p.bubble);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                    }
                    icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(14.0, 0.0), egui::vec2(15.0, 15.0)), p.weak);
                    let right = match v.info() {
                        Some(info) => {
                            let n = info.changes.len();
                            let counts = if info.ahead > 0 || info.behind > 0 { format!("  ↑{} ↓{}", info.ahead, info.behind) } else { String::new() };
                            format!("{}{}{}", info.branch, if n > 0 { "*" } else { "" }, counts)
                        }
                        None => String::new(),
                    };
                    let rg = ui.painter().layout_no_wrap(right, egui::FontId::proportional(12.0), p.weak);
                    let rw = rg.size().x;
                    ui.painter().galley(egui::pos2(rect.right() - 8.0 - rw, rect.center().y - rg.size().y / 2.0), rg, p.weak);
                    let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - rw - 14.0, rect.max.y)));
                    clip.text(egui::pos2(rect.left() + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, v.name(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                    if resp.clicked() {
                        pick = Some(i);
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Changes")).small().bold().color(p.weak));
            }
            for (i, v) in self.views.iter_mut().enumerate() {
                if many {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                    }
                    icons::paint(ui.painter(), if v.open { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(rect.left() + 10.0, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
                    ui.painter().text(egui::pos2(rect.left() + 24.0, rect.center().y), egui::Align2::LEFT_CENTER, v.name(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                    if resp.clicked() {
                        v.open = !v.open;
                    }
                    if !v.open {
                        continue;
                    }
                }
                // one id space per folder: with several open, their commit boxes must not share an id
                ui.push_id(("scm-folder", i), |ui| v.body(ui, p, i == active));
                if std::mem::take(&mut v.picked_change) {
                    picked_change = Some(i);
                }
                if many {
                    ui.add_space(6.0);
                }
            }
        });
        if let Some(i) = pick {
            self.active = i;
        }
        for (i, v) in self.views.iter_mut().enumerate() {
            if picked_change.is_some_and(|picked| picked != i) {
                v.clear_selection();
            }
            v.dialogs(&ctx, p);
            if let Some(f) = v.open_request.take() {
                self.open_request = Some(f);
            }
        }
    }

    /// What differs in the chosen file.
    pub fn panel(&mut self, ui: &mut egui::Ui, p: &Palette, closable: bool) {
        let Some((v, (path, staged), diff)) = self.views.iter().find_map(|v| Some((v, v.selected.as_ref()?, v.diff.as_ref()?))) else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(tr("Select a change to see what differs.")).color(p.weak));
            });
            return;
        };
        let closed = ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let closed = closable && icons::button(ui, Icon::Close, tr("Close diff"), false, p).clicked();
            if *staged {
                ui.label(RichText::new(tr("Staged changes")).small().color(p.weak));
            }
            let count = |k: Kind| diff.lines.iter().filter(|(l, _)| *l == k).count();
            ui.label(RichText::new(format!("-{}", count(Kind::Del))).color(p.bad).bold());
            ui.label(RichText::new(format!("+{}", count(Kind::Add))).color(p.ok).bold());
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(path).bold()).truncate()).tip(path);
            });
            closed
        }).inner).inner;
        if closed {
            self.clear_selection();
            ui.ctx().request_repaint();
            return;
        }
        ui.add_space(6.0);
        if diff.lines.is_empty() && !diff.binary {
            ui.label(RichText::new(tr("No differences.")).color(p.weak));
        }
        egui::ScrollArea::vertical().id_salt((v.idx, path, staged)).auto_shrink([false, false])
            .show(ui, |ui| crate::ui::diff_lines(ui, diff, p));
    }
}

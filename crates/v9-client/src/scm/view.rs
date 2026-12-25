//! Drawing one folder's source control: the branch row, the commit box, the changes, stashes and history.

use super::*;
use crate::theme::Tip;

const SECTION_CHEVRON_X: f32 = 10.0;
const CHANGE_ICON_X: f32 = 26.0;
const CHANGE_LABEL_X: f32 = 42.0;

impl RepoView {
    /// The commit box, the changes, the stashes and (when `history`) the log of this folder.
    pub(super) fn body(&mut self, ui: &mut egui::Ui, p: &Palette, history: bool) {
        match self.repo.clone() {
            Repo::Unknown | Repo::Missing => {
                ui.label(RichText::new(tr("This folder was not found.")).color(p.weak));
            }
            Repo::NoGit => {
                ui.label(RichText::new(tr("Git is not installed on this computer.")).color(p.weak));
            }
            Repo::NoRepo => self.no_repo(ui, p),
            Repo::Found(info) => self.repo_view(ui, &info, p, history),
        }
        if let Some(job) = &self.job {
            ui.label(RichText::new(tr(job.label)).small().color(p.weak));
        }
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).small().color(p.bad));
        }
    }

    fn no_repo(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(6.0);
        ui.label(RichText::new(tr("There is no Git repository in this folder. Initialize one to track changes with Git.")).color(p.weak));
        ui.add_space(6.0);
        if crate::ui::primary_button(ui, tr("Initialize repository"), self.job.is_none(), p) {
            self.init();
        }
        ui.add_space(6.0);
        ui.label(RichText::new(tr("Or publish this folder to a GitHub repository. It needs the GitHub CLI (gh), signed in.")).color(p.weak));
        ui.add_space(6.0);
        if crate::ui::primary_button(ui, tr("Publish to GitHub"), self.job.is_none(), p) {
            self.open_publish();
        }
    }

    fn open_publish(&mut self) {
        self.publish = Some(Publish { name: self.name(), private: true });
    }

    /// The branch row: click for the branches, a new branch, a merge.
    fn branch_row(&mut self, ui: &mut egui::Ui, info: &Info, p: &Palette) {
        let dirty = if info.changes.is_empty() { "" } else { "*" };
        let name = if info.branch.is_empty() { "—".to_string() } else { format!("{}{}", info.branch, dirty) };
        let width = ui.available_width();
        let (resp, label_rect, sync) = selector_row(ui, width, &name, tr("Switch branch"), info.has_remote.then(|| tr("Sync")), p);
        let icon = egui::Rect::from_center_size(resp.rect.left_center() + egui::vec2(16.0, 0.0), egui::vec2(16.0, 16.0));
        icons::paint(ui.painter(), Icon::Branch, icon, p.weak);
        let label_rect = egui::Rect::from_min_max(egui::pos2(resp.rect.left() + 32.0, label_rect.top()), label_rect.max);
        let painter = ui.painter().with_clip_rect(label_rect);
        let galley = painter.layout_no_wrap(name, egui::FontId::proportional(14.0), p.text);
        let x = label_rect.left() + galley.size().x + 8.0;
        painter.galley(egui::pos2(label_rect.left(), label_rect.center().y - galley.size().y / 2.0), galley, p.text);
        if info.ahead > 0 || info.behind > 0 {
            painter.text(egui::pos2(x, label_rect.center().y), egui::Align2::LEFT_CENTER, format!("↑{} ↓{}", info.ahead, info.behind), egui::FontId::proportional(12.0), p.weak);
        }
        if sync && self.job.is_none() {
            self.push(true);
        }
        let (mut checkout, mut merge, mut create, mut delete) = (None::<String>, None::<String>, false, None::<String>);
        egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_START).show(|ui| {
            crate::theme::menu_look(ui);
            ui.set_min_width(240.0);
            if ui.button(tr("Create new branch…")).clicked() {
                create = true;
                ui.close();
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for b in &info.branches {
                    if crate::theme::menu_option(ui, b.as_str(), *b == info.branch).clicked() {
                        checkout = Some(b.clone());
                        ui.close();
                    }
                }
                for b in &info.remote_branches {
                    if crate::theme::menu_option(ui, RichText::new(format!("{b}  ☁")).color(p.weak), false).clicked() {
                        checkout = Some(b.clone());
                        ui.close();
                    }
                }
            });
            let others: Vec<&String> = info.branches.iter().filter(|b| **b != info.branch).collect();
            if !others.is_empty() && !info.changes.iter().any(|c| c.conflicted()) {
                ui.separator();
                ui.menu_button(tr("Merge branch into current"), |ui| {
                    crate::theme::menu_look(ui);
                    for b in &others {
                        if ui.button(*b).clicked() {
                            merge = Some((*b).clone());
                            ui.close();
                        }
                    }
                });
                ui.menu_button(tr("Delete branch"), |ui| {
                    crate::theme::menu_look(ui);
                    for b in &others {
                        if ui.button(*b).clicked() {
                            delete = Some((*b).clone());
                            ui.close();
                        }
                    }
                });
            }
        });
        if create {
            self.new_branch = Some(String::new());
        }
        if let Some(b) = checkout {
            if b != info.branch {
                self.act(&["checkout", &b]);
            }
        }
        if let Some(b) = merge {
            self.act(&["merge", "--no-edit", &b]);
        }
        if let Some(b) = delete {
            self.confirm = Some(Confirm::DeleteBranch(b, false));
        }
    }

    fn repo_view(&mut self, ui: &mut egui::Ui, info: &Info, p: &Palette, history: bool) {
        ui.spacing_mut().item_spacing.y = 8.0;
        self.branch_row(ui, info, p);
        let conflicts: Vec<&Change> = info.changes.iter().filter(|c| c.conflicted()).collect();
        if info.merging {
            ui.horizontal(|ui| {
                ui.label(RichText::new(if conflicts.is_empty() { tr("Merge ready to commit") } else { tr("Merge in progress") }).small().color(p.warn_line));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(tr("Abort merge")).clicked() {
                        self.confirm = Some(Confirm::AbortMerge);
                    }
                });
            });
        }
        if info.rebasing {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("Rebase in progress")).small().color(p.warn_line));
                if ui.add_enabled(conflicts.is_empty(), egui::Button::new(tr("Continue")).small()).clicked() {
                    self.act(&["rebase", "--continue"]);
                }
                if ui.small_button(tr("Skip")).clicked() {
                    self.act(&["rebase", "--skip"]);
                }
                if ui.small_button(tr("Abort rebase")).clicked() {
                    self.confirm = Some(Confirm::AbortRebase);
                }
            });
        }
        // the message and the commit button
        let message_id = ui.make_persistent_id("commit-message");
        if ui.memory(|m| m.has_focus(message_id)) {
            crate::ui::multiline_shortcuts(ui);
        }
        // room round the box: above it from the branch row, below it from the button
        ui.add_space(6.0);
        let edit = crate::theme::input_with(ui, egui::TextEdit::multiline(&mut self.message).id(message_id).desired_rows(3).desired_width(f32::INFINITY).hint_text(tr("Message (Cmd+Enter to commit)")), egui::Margin { left: 14, right: 14, top: 12, bottom: 12 });
        ui.add_space(8.0);
        let quick = edit.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let available = |mode: CommitMode| self.job.is_none() && mode.available(info, !self.message.trim().is_empty());
        if let Some(mode) = commit_button(ui, available, p).or_else(|| quick.then_some(CommitMode::Commit)) {
            self.commit(mode);
        }
        if !info.changes.is_empty() && !info.merging && info.has_commits && ui.add(egui::Button::new(tr("Stash changes")).min_size(egui::vec2(ui.available_width(), 32.0))).tip(tr("Put the changes aside, the message names the stash")).clicked() {
            self.stash();
        }
        if !info.has_remote && info.has_commits && ui.add(egui::Button::new(tr("Publish to GitHub")).min_size(egui::vec2(ui.available_width(), 32.0))).clicked() && self.job.is_none() {
            self.open_publish();
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        if !conflicts.is_empty() {
            let mut open = self.conflicts_open;
            section(ui, &mut open, tr("Merge conflicts"), conflicts.len(), None, p);
            self.conflicts_open = open;
            if open {
                for c in conflicts {
                    self.row(ui, c, false, p);
                }
            }
        }
        let staged: Vec<&Change> = info.changes.iter().filter(|c| c.staged()).collect();
        let work: Vec<&Change> = info.changes.iter().filter(|c| c.unstaged()).collect();
        if !staged.is_empty() {
            let mut open = self.staged_open;
            if section(ui, &mut open, tr("Staged changes"), staged.len(), Some((Icon::Minus, tr("Unstage all"))), p) {
                self.act(&["reset", "-q"]);
            }
            self.staged_open = open;
            if open {
                for c in staged {
                    self.row(ui, c, true, p);
                }
            }
        }
        if !work.is_empty() || info.changes.is_empty() {
            let mut open = self.changes_open;
            if section(ui, &mut open, tr("Changes"), work.len(), Some((Icon::Plus, tr("Stage all"))), p) {
                self.act(&["add", "-A"]);
            }
            self.changes_open = open;
            if open {
                if work.is_empty() {
                    ui.label(RichText::new(tr("No changes.")).small().color(p.weak));
                }
                for c in work {
                    self.row(ui, c, false, p);
                }
            }
        }
        if !info.stashes.is_empty() {
            let mut open = self.stash_open;
            section(ui, &mut open, tr("Stashes"), info.stashes.len(), None, p);
            self.stash_open = open;
            if open {
                for s in &info.stashes {
                    self.stash_row(ui, s, p);
                }
            }
        }
        if history && !self.log.is_empty() {
            let mut open = self.history_open;
            section(ui, &mut open, tr("History"), self.log.len(), None, p);
            self.history_open = open;
            if open {
                let n = self.log.len();
                for (i, c) in self.log.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
                    resp.tip(format!("{} · {} · {}", c.hash, c.author, c.when));
                    let x = rect.left() + 14.0;
                    let stroke = egui::Stroke::new(1.5, p.accent.gamma_multiply(0.6));
                    ui.painter().line_segment([egui::pos2(x, if i == 0 { rect.center().y } else { rect.top() }), egui::pos2(x, if i + 1 == n { rect.center().y } else { rect.bottom() })], stroke);
                    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 4.0, p.accent);
                    let clip = ui.painter().with_clip_rect(rect.shrink2(egui::vec2(4.0, 0.0)));
                    clip.text(egui::pos2(rect.left() + 28.0, rect.center().y), egui::Align2::LEFT_CENTER, &c.subject, egui::TextStyle::Body.resolve(ui.style()), p.text);
                }
            }
        }
    }

    fn stash_row(&mut self, ui: &mut egui::Ui, s: &Stash, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
        }
        let hovered = resp.hovered() || resp.contains_pointer();
        section_guide(ui, rect, p);
        let right = if hovered { rect.right() - 84.0 } else { rect.right() - 6.0 };
        let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y)));
        // "On main: message" or "WIP on main: abc123 subject"
        clip.text(egui::pos2(rect.left() + 24.0, rect.center().y), egui::Align2::LEFT_CENTER, &s.text, egui::TextStyle::Body.resolve(ui.style()), p.text);
        resp.tip(&s.name);
        if hovered {
            let mut x = rect.right() - 14.0;
            let mut button = |ui: &mut egui::Ui, icon: Icon, tip: &str| -> bool {
                let r = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(22.0, 22.0));
                x -= 24.0;
                let b = ui.interact(r, ui.make_persistent_id(("scm_stash", &s.name, tip)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
                if b.hovered() {
                    ui.painter().rect_filled(r, 5.0, p.line);
                }
                icons::paint(ui.painter(), icon, r, p.text);
                b.clicked()
            };
            if button(ui, Icon::Trash, tr("Drop stash")) {
                self.confirm = Some(Confirm::DropStash(s.name.clone()));
            }
            if button(ui, Icon::ArrowDown, tr("Pop stash: apply it and remove it")) {
                self.act(&["stash", "pop", &s.name]);
            }
            if button(ui, Icon::Copy, tr("Apply stash and keep it")) {
                self.act(&["stash", "apply", &s.name]);
            }
        }
    }

    pub(super) fn row(&mut self, ui: &mut egui::Ui, c: &Change, staged: bool, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let selected = self.selected.as_ref().is_some_and(|(s, st)| *s == c.path && *st == staged);
        if selected {
            ui.painter().rect_filled(rect, 6.0, p.bubble);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
        }
        section_guide(ui, rect, p);
        let (name, dir) = match c.path.rsplit_once('/') {
            Some((d, n)) => (n, d),
            None => (c.path.as_str(), ""),
        };
        crate::code::paint_file_icon_sized(ui.painter(), name, egui::pos2(rect.left() + CHANGE_ICON_X, rect.center().y), p, 24.0);
        let letter = if c.conflicted() {
            '!'
        } else {
            match if staged { c.x } else { c.y } {
                '?' => 'U',
                l => l,
            }
        };
        let color = match letter {
            'M' => p.warn_line,
            'A' | 'U' => p.ok,
            'D' | '!' => p.bad,
            _ => p.accent,
        };
        let hovered = resp.hovered() || resp.contains_pointer();
        let right = if hovered { rect.right() - 84.0 } else { rect.right() - 22.0 };
        let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y)));
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = clip.layout_no_wrap(name.to_string(), font, if letter == 'D' { p.weak } else { p.text });
        let w = galley.size().x;
        clip.galley(egui::pos2(rect.left() + CHANGE_LABEL_X, rect.center().y - galley.size().y / 2.0), galley, p.text);
        if !dir.is_empty() {
            clip.text(egui::pos2(rect.left() + CHANGE_LABEL_X + w + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, dir, egui::TextStyle::Small.resolve(ui.style()), p.weak);
        }
        ui.painter().text(egui::pos2(rect.right() - 10.0, rect.center().y), egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(12.5), color);
        if resp.clicked() {
            self.select(c, staged);
        }
        let path = c.path.clone();
        let full = self.root().map(|r| r.join(&c.path));
        let mut pick: Option<&str> = None;
        if let Some(full) = &full {
            crate::ui::file_menu::hover(&resp, full);
        }
        resp.context_menu(|ui| {
            crate::theme::menu_look(ui);
            if c.conflicted() {
                if ui.button(tr("Accept current change (ours)")).clicked() {
                    pick = Some("--ours");
                    ui.close();
                }
                if ui.button(tr("Accept incoming change (theirs)")).clicked() {
                    pick = Some("--theirs");
                    ui.close();
                }
                if ui.button(tr("Mark as resolved")).clicked() {
                    pick = Some("");
                    ui.close();
                }
                ui.separator();
            }
            if let Some(full) = &full {
                crate::ui::file_menu::file_menu(ui, full);
            }
        });
        match pick {
            Some("") => self.act(&["add", "--", &path]),
            Some(side) => {
                self.act(&["checkout", side, "--", &path]);
                if self.notice.is_none() {
                    self.act(&["add", "--", &path]);
                }
            }
            None => {}
        }
        if hovered {
            let mut x = rect.right() - 36.0;
            let mut button = |ui: &mut egui::Ui, icon: Icon, tip: &str| -> bool {
                let r = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(22.0, 22.0));
                x -= 24.0;
                let b = ui.interact(r, ui.make_persistent_id(("scm_btn", &c.path, staged, tip)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
                if b.hovered() {
                    ui.painter().rect_filled(r, 5.0, p.line);
                }
                icons::paint(ui.painter(), icon, r, p.text);
                b.clicked()
            };
            if c.conflicted() {
                if button(ui, Icon::Check, tr("Mark as resolved")) {
                    self.act(&["add", "--", &path]);
                }
            } else if staged {
                if button(ui, Icon::Minus, tr("Unstage")) {
                    self.act(&["reset", "-q", "--", &path]);
                }
            } else {
                if button(ui, Icon::Plus, tr("Stage")) {
                    self.act(&["add", "--", &path]);
                }
                if button(ui, Icon::Undo, tr("Discard changes")) {
                    self.confirm = Some(Confirm::Discard(path.clone()));
                }
            }
            if c.y != 'D' && c.x != 'D' && button(ui, Icon::File, tr("Open file")) {
                if let Some(root) = self.root() {
                    self.open_request = Some(root.join(&path));
                }
            }
        }
    }
}

/// A source-control selector with an optional refresh action inside its frame.
pub(crate) fn selector_row(ui: &mut egui::Ui, width: f32, label: &str, tip: &str, refresh_tip: Option<&str>, p: &Palette) -> (egui::Response, egui::Rect, bool) {
    let (rect, row) = ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::hover());
    let arrow = egui::Rect::from_min_max(egui::pos2(rect.right() - 28.0, rect.top()), rect.max);
    let refresh = egui::Rect::from_center_size(rect.right_center() - egui::vec2(42.0, 0.0), egui::vec2(24.0, 24.0));
    let label_end = if refresh_tip.is_some() { refresh.left() } else { arrow.left() };
    let main = egui::Rect::from_min_max(rect.min, egui::pos2(label_end, rect.bottom()));
    let menu = ui.interact(main, row.id.with("menu"), egui::Sense::click());
    menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, label));
    let chevron = ui.interact(arrow, row.id.with("chevron"), egui::Sense::CLICK);
    let menu = menu.union(chevron).with_new_rect(rect).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
    ui.painter().rect(rect, 8.0, if menu.hovered() || menu.has_focus() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let icon = egui::Rect::from_center_size(rect.right_center() - egui::vec2(16.0, 0.0), egui::vec2(14.0, 14.0));
    icons::paint(ui.painter(), Icon::ChevronDown, icon, p.weak);

    let mut refreshed = false;
    if let Some(tip) = refresh_tip {
        let response = ui.interact(refresh, row.id.with("refresh"), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(refresh, 5.0, p.line);
        }
        icons::paint(ui.painter(), Icon::Refresh, refresh, p.text);
        refreshed = response.clicked();
    }
    let label_rect = egui::Rect::from_min_max(rect.min + egui::vec2(10.0, 0.0), main.max - egui::vec2(4.0, 0.0));
    (menu, label_rect, refreshed)
}

fn section_guide(ui: &egui::Ui, rect: egui::Rect, p: &Palette) {
    ui.painter().vline(rect.left() + SECTION_CHEVRON_X, rect.y_range(), egui::Stroke::new(1.0, p.weak.gamma_multiply(0.35)));
}

fn commit_button(ui: &mut egui::Ui, available: impl Fn(CommitMode) -> bool, p: &Palette) -> Option<CommitMode> {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::hover());
    let split = rect.right() - 34.0_f32.min(rect.width() / 3.0);
    let main_rect = egui::Rect::from_min_max(rect.min, egui::pos2(split, rect.bottom()));
    let arrow_rect = egui::Rect::from_min_max(egui::pos2(split, rect.top()), rect.max);
    let enabled = available(CommitMode::Commit);
    let commit_label = tr("Commit");
    let more_label = tr("More commit options");
    let main = ui.interact(main_rect, response.id.with("commit"), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let main = if enabled { main.on_hover_cursor(egui::CursorIcon::PointingHand) } else { main };
    let arrow = ui.interact(arrow_rect, response.id.with("more"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(more_label);
    main.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, commit_label));
    arrow.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, more_label));

    let painter = ui.painter();
    let white = egui::Color32::WHITE;
    let (fill, color) = if enabled { (p.accent, white) } else { (p.bubble, p.weak) };
    let arrow_color = if enabled { white } else { p.text };
    painter.rect_filled(rect, 6.0, fill);
    for (response, clip, interactive) in [(&main, main_rect, enabled), (&arrow, arrow_rect, true)] {
        if interactive && (response.hovered() || response.has_focus()) {
            painter.with_clip_rect(clip).rect_filled(rect, 6.0, fill.lerp_to_gamma(arrow_color, 0.13));
        }
    }
    painter.vline(split, rect.top() + 7.0..=rect.bottom() - 7.0, egui::Stroke::new(1.0, arrow_color.gamma_multiply(0.45)));
    let label_painter = painter.with_clip_rect(main_rect);
    let label = label_painter.layout_no_wrap(commit_label.to_string(), crate::ui::bold_font(14.0), color);
    let left = main_rect.center().x - (label.size().x + 22.0) / 2.0;
    let check = egui::Rect::from_center_size(egui::pos2(left + 8.0, rect.center().y), egui::vec2(16.0, 16.0));
    icons::paint(&label_painter, Icon::Check, check, color);
    label_painter.galley(egui::pos2(left + 22.0, rect.center().y - label.size().y / 2.0), label, color);
    icons::paint(painter, Icon::ChevronDown, egui::Rect::from_center_size(arrow_rect.center(), egui::vec2(14.0, 14.0)), arrow_color);

    let mut picked = main.clicked().then_some(CommitMode::Commit);
    egui::Popup::menu(&arrow).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        crate::theme::menu_look(ui);
        for (mode, label) in [
            (CommitMode::Commit, "Commit"),
            (CommitMode::Amend, "Commit (Amend)"),
            (CommitMode::Push, "Commit and Push"),
            (CommitMode::Sync, "Commit and Sync"),
        ] {
            if mode == CommitMode::Push {
                ui.separator();
            }
            if ui.add_enabled(available(mode), egui::Button::new(tr(label))).clicked() {
                picked = Some(mode);
                ui.close();
            }
        }
    });
    picked
}

/// A section title with its fold chevron, a count and one action. True when the action is clicked.
fn section(ui: &mut egui::Ui, open: &mut bool, title: &str, count: usize, action: Option<(Icon, &str)>, p: &Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
    }
    icons::paint(ui.painter(), if *open { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(egui::pos2(rect.left() + SECTION_CHEVRON_X, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
    let galley = ui.painter().layout_no_wrap(title.to_string(), egui::TextStyle::Body.resolve(ui.style()), p.text);
    let w = galley.size().x;
    ui.painter().galley(egui::pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
    let number = ui.painter().layout_no_wrap(count.to_string(), egui::TextStyle::Small.resolve(ui.style()), egui::Color32::WHITE);
    let size = egui::vec2((number.size().x + 10.0).max(22.0), 18.0);
    let badge = egui::Rect::from_center_size(egui::pos2(rect.left() + 30.0 + w + size.x / 2.0, rect.center().y), size);
    ui.painter().rect_filled(badge, 9.0, p.badge);
    ui.painter().galley(badge.center() - number.size() / 2.0, number, egui::Color32::WHITE);
    let mut clicked = false;
    let mut toggled = resp.clicked();
    if let Some((icon, tip)) = action {
        if resp.hovered() || resp.contains_pointer() {
            let r = egui::Rect::from_center_size(egui::pos2(rect.right() - 14.0, rect.center().y), egui::vec2(22.0, 22.0));
            let b = ui.interact(r, ui.make_persistent_id(("scm_section", title)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tip);
            if b.hovered() {
                ui.painter().rect_filled(r, 5.0, p.line);
            }
            icons::paint(ui.painter(), icon, r, p.text);
            clicked = b.clicked();
            if clicked {
                toggled = false;
            }
        }
    }
    if toggled {
        *open = !*open;
    }
    clicked
}

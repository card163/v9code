//! The confirmations and forms of a folder's source control: discard, drop a stash, abort a merge, delete a branch, publish.

use super::*;

impl RepoView {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(what) = self.confirm.clone() {
            let (mut go, mut cancel) = (false, false);
            let (title, text, button) = match &what {
                Confirm::Discard(path) => (tr("Discard changes"), trf("Discard changes to {}? This cannot be undone.", &[path]), tr("Discard")),
                Confirm::DropStash(name) => (tr("Drop stash"), trf("Drop {}? This cannot be undone.", &[name]), tr("Drop")),
                Confirm::AbortMerge => (tr("Abort merge"), tr("Abort the merge and go back to before it?").to_string(), tr("Abort merge")),
                Confirm::AbortRebase => (tr("Abort rebase"), tr("Abort the rebase and go back to before it?").to_string(), tr("Abort rebase")),
                Confirm::DeleteBranch(b, false) => (tr("Delete branch"), trf("Delete the branch {}?", &[b]), tr("Delete")),
                Confirm::DeleteBranch(b, true) => (tr("Delete branch"), trf("{} is not fully merged. Delete it anyway? Its commits may be lost.", &[b]), tr("Delete")),
            };
            egui::Window::new(title).id(egui::Id::NULL.with(("scm_confirm", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(text);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui::dialog_button(ui, button, true).clicked() {
                        go = true;
                    }
                    if crate::ui::dialog_button(ui, tr("Cancel"), true).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                match what {
                    Confirm::Discard(path) => {
                        if let Some(info) = self.info().cloned() {
                            if info.changes.iter().any(|c| c.path == path && c.untracked()) {
                                self.notice = std::fs::remove_file(info.root.join(&path)).err().map(|e| e.to_string());
                                self.force = true;
                            } else {
                                self.act(&["restore", "--source=HEAD", "--staged", "--worktree", "--", &path]);
                            }
                        }
                    }
                    Confirm::DropStash(name) => self.act(&["stash", "drop", &name]),
                    Confirm::AbortMerge => self.act(&["merge", "--abort"]),
                    Confirm::AbortRebase => self.act(&["rebase", "--abort"]),
                    Confirm::DeleteBranch(b, force) => {
                        self.act(&["branch", if force { "-D" } else { "-d" }, &b]);
                        // git refuses an unmerged branch: ask again before forcing it
                        if !force && self.notice.as_deref().is_some_and(|n| n.contains("not fully merged")) {
                            self.notice = None;
                            self.confirm = Some(Confirm::DeleteBranch(b, true));
                            return;
                        }
                    }
                }
            }
            if go || cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.confirm = None;
            }
        }
        if let Some(mut name) = self.new_branch.take() {
            let (mut go, mut cancel) = (false, false);
            egui::Window::new(tr("Create new branch…")).id(egui::Id::NULL.with(("scm_branch", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(300.0);
                let r = crate::theme::input(ui, egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY).hint_text(tr("Branch name")));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !name.trim().is_empty() {
                    go = true;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui::dialog_button(ui, tr("Create"), !name.trim().is_empty()).clicked() {
                        go = true;
                    }
                    if crate::ui::dialog_button(ui, tr("Cancel"), true).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                self.act(&["checkout", "-b", name.trim()]);
            } else if !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.new_branch = Some(name);
            }
        }
        if let Some(mut pubs) = self.publish.take() {
            let (mut go, mut cancel) = (false, false);
            egui::Window::new(tr("Publish to GitHub")).id(egui::Id::NULL.with(("scm_publish", self.idx))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(tr("Repository name")).small().color(p.weak));
                crate::theme::input(ui, egui::TextEdit::singleline(&mut pubs.name).desired_width(f32::INFINITY));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut pubs.private, true, tr("Private"));
                    ui.selectable_value(&mut pubs.private, false, tr("Public"));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::ui::dialog_button(ui, tr("Publish"), !pubs.name.trim().is_empty()).clicked() {
                        go = true;
                    }
                    if crate::ui::dialog_button(ui, tr("Cancel"), true).clicked() {
                        cancel = true;
                    }
                });
            });
            if go {
                self.publish_now(pubs.name.trim().to_string(), pubs.private);
            } else if !cancel && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.publish = Some(pubs);
            }
        }
    }
}

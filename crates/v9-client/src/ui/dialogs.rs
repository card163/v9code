//! Modal dialogs and menus around projects: add project, restore, agent questions.

use super::*;

impl App {
    /// Projects (pick one for new threads, add, remove) and the connection, as one menu.
    pub(super) fn project_menu(&mut self, ui: &mut egui::Ui, p: &theme::Palette, target: &str) {
        ui.set_width(250.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let mut remove = None;
        let mut pick: Option<Option<String>> = None;
        let current = self.target_project(target);
        // search box; focused when the menu opens
        let focus_key = egui::Id::NULL.with("project_search_focus");
        egui::Frame::new().fill(p.side).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(9).inner_margin(Margin::symmetric(8, 0)).show(ui, |ui| {
            ui.set_height(30.0);
            ui.horizontal_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
                icons::paint(ui.painter(), Icon::Search, r, p.weak);
                ui.add_space(4.0);
                let edit = ui.add(egui::TextEdit::singleline(&mut self.draft.project_search).hint_text(tr("Search folders…")).frame(egui::Frame::new()).desired_width(f32::INFINITY));
                if ui.ctx().data_mut(|d| d.get_temp::<bool>(focus_key)).unwrap_or(false) {
                    edit.request_focus();
                    ui.ctx().data_mut(|d| d.insert_temp(focus_key, false));
                }
            });
        });
        ui.add_space(4.0);
        if menu_row(ui, Icon::Close, tr("No project"), p) {
            pick = Some(None);
            ui.close();
        }
        // most recently used first: the newest thread of a project says when it was last used
        let needle = self.draft.project_search.trim().to_lowercase();
        let mut projects: Vec<(i64, crate::model::Project)> = self
            .state
            .projects
            .iter()
            .enumerate()
            .map(|(i, pr)| {
                let used = self.state.threads.iter().rposition(|t| t.project.as_deref() == Some(pr.id.as_str())).map_or(-1, |n| n as i64);
                (used * 1000 + i as i64, pr.clone())
            })
            .filter(|(_, pr)| needle.is_empty() || pr.name.to_lowercase().contains(&needle) || pr.roots().iter().any(|r| r.to_lowercase().contains(&needle)))
            .collect();
        projects.sort_by_key(|a| std::cmp::Reverse(a.0));
        if !projects.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr("Recent")).small().color(p.weak));
        } else if !needle.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(tr("No matching folder")).small().color(p.weak));
        }
        for (_, pr) in projects {
            let selected = current.as_deref() == Some(pr.id.as_str());
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(pr.roots().join("\n"));
            if resp.hovered() {
                ui.painter().rect_filled(rect, 8.0, p.bubble);
            }
            icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(rect.left_center() + egui::vec2(18.0, 0.0), egui::vec2(16.0, 16.0)), p.weak);
            ui.painter().text(rect.left_center() + egui::vec2(34.0, 0.0), egui::Align2::LEFT_CENTER, &pr.name, egui::TextStyle::Body.resolve(ui.style()), p.text);
            let right = egui::Rect::from_center_size(rect.right_center() - egui::vec2(18.0, 0.0), egui::vec2(22.0, 22.0));
            let over_trash = resp.hovered() && ui.input(|i| i.pointer.hover_pos()).is_some_and(|h| right.contains(h));
            if resp.hovered() {
                icons::paint(ui.painter(), Icon::Trash, right, if over_trash { p.bad } else { p.weak });
            } else if selected {
                icons::paint(ui.painter(), Icon::Check, right, p.accent);
            }
            if resp.clicked() {
                if over_trash {
                    remove = Some(pr.id.clone());
                } else {
                    pick = Some(Some(pr.id.clone()));
                    ui.close();
                }
            }
        }
        ui.add_space(4.0);
        ui.separator();
        if menu_row(ui, Icon::Plus, tr("Add project…"), p) {
            self.adding_project = true;
            ui.close();
        }
        if let Some(pick) = pick {
            self.set_target(target, Some(pick), None);
        }
        if let Some(id) = remove {
            if current.as_deref() == Some(id.as_str()) {
                self.set_target(target, Some(None), None);
            }
            if self.draft.new_project.as_deref() == Some(id.as_str()) {
                self.draft.new_project = None;
            }
            self.state.delete_project(&id);
            self.dirty = true;
        }
    }

    /// "Add a project": a folder picked on this computer (when the proxy runs here), or a path typed
    /// for a proxy on another machine.
    pub(super) fn add_project_dialog(&mut self, ctx: &egui::Context) {
        if !self.adding_project {
            return;
        }
        let p = palette_of(ctx);
        let mut close = scrim(ctx, "add_project_scrim");
        let editing = self.editing_project.clone();
        let heading = if editing.is_some() { tr("Edit project") } else { tr("Create project") };
        egui::Window::new(heading).order(egui::Order::Foreground).title_bar(false).frame(egui::Frame::window(&ctx.global_style()).corner_radius(16).inner_margin(Margin::same(20))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).fixed_size([460.0, 0.0]).show(ctx, |ui| {
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                ui.style_mut().text_styles.insert(style, egui::FontId::proportional(14.0));
            }
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            project_dialog_title(ui, &p, heading, &mut close);
            ui.add_space(14.0);
            self.project_name_row(ui, &p);
            ui.add_space(16.0);
            source_folders_header(ui, &p);
            ui.add_space(8.0);
            let (drop_at, add) = self.project_folders_card(ui, &p);
            if let Some(i) = drop_at {
                self.add_paths.remove(i);
            }
            if add {
                self.pick_project_folders();
            }
            ui.add_space(18.0);
            self.project_buttons(ui, &p, heading, &editing, &mut close);
        });
        if close {
            self.adding_project = false;
            self.editing_project = None;
            self.add_project = Project::default();
            self.add_paths.clear();
        }
    }


    /// The name of the project, with a folder glyph in a cell on the left.
    fn project_name_row(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        // the name, with a folder glyph in a cell on the left
        let width = ui.available_width();
        let (row, _) = ui.allocate_exact_size(egui::vec2(width, DIALOG_ROW_H), egui::Sense::hover());
        let stroke = egui::Stroke::new(1.0, p.line);
        ui.painter().rect(row, 10.0, p.card, stroke, egui::StrokeKind::Inside);
        let cell = egui::Rect::from_min_size(row.min, egui::vec2(DIALOG_ROW_H, DIALOG_ROW_H));
        ui.painter().vline(cell.right(), row.y_range(), stroke);
        icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(cell.center(), egui::vec2(18.0, 18.0)), p.text);
        let edit = egui::Rect::from_min_max(egui::pos2(cell.right() + 8.0, row.top() + 4.0), egui::pos2(row.right() - 8.0, row.bottom() - 4.0));
        ui.put(edit, egui::TextEdit::singleline(&mut self.add_project.name).hint_text(tr("Project name")).frame(egui::Frame::NONE).desired_width(edit.width()).align(egui::Align2::LEFT_CENTER));
    }

    /// The folders of the project: a card of rows, then the "add" row (or a centred invitation
    /// while empty). Returns the row whose cross was clicked, and whether "add" was.
    fn project_folders_card(&self, ui: &mut egui::Ui, p: &theme::Palette) -> (Option<usize>, bool) {
        let stroke = egui::Stroke::new(1.0, p.line);
        // the folders: a card of rows, then the "add" row (or a centred invitation while empty)
        let mut drop_at = None;
        let mut add = false;
        let frame = egui::Frame::new().fill(p.card).stroke(stroke).corner_radius(10);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.add_paths.is_empty() {
                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(tr("Add folders on this computer")).color(p.weak));
                    ui.add_space(10.0);
                    let label = tr("Add");
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let galley = ui.painter().layout_no_wrap(label.to_string(), font, p.text);
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0 + 6.0 + galley.size().x + 28.0, 32.0), egui::Sense::click());
                    let fill = if resp.hovered() { ui.visuals().widgets.hovered.weak_bg_fill } else { p.bubble };
                    ui.painter().rect_filled(r, 8.0, fill);
                    let left = r.left() + 14.0;
                    icons::paint(ui.painter(), Icon::FolderPlus, egui::Rect::from_center_size(egui::pos2(left + 9.0, r.center().y), egui::vec2(18.0, 18.0)), p.text);
                    ui.painter().galley(egui::pos2(left + 24.0, r.center().y - galley.size().y / 2.0), galley, p.text);
                    add = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                });
                ui.add_space(14.0);
            } else {
                // a long list scrolls inside the card so the buttons below stay on screen
                let max_list_h = (ui.ctx().content_rect().height() - 300.0).clamp(DIALOG_ROW_H, 4.0 * DIALOG_ROW_H);
                let list_h = (self.add_paths.len() as f32 * DIALOG_ROW_H).min(max_list_h);
                egui::ScrollArea::vertical().min_scrolled_height(list_h).max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                    for (i, path) in self.add_paths.iter().enumerate() {
                        let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), DIALOG_ROW_H), egui::Sense::hover());
                        icons::paint(ui.painter(), Icon::Folder, egui::Rect::from_center_size(egui::pos2(row.left() + 19.0, row.center().y), egui::vec2(20.0, 20.0)), p.weak);
                        let name = path.trim_end_matches('/').rsplit('/').find(|s| !s.is_empty()).unwrap_or(path.as_str());
                        let x = egui::Rect::from_center_size(egui::pos2(row.right() - 19.0, row.center().y), egui::vec2(24.0, 24.0));
                        let start = row.left() + 38.0;
                        let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), egui::TextStyle::Body.resolve(ui.style()), p.text);
                        job.wrap = egui::text::TextWrapping { max_width: x.left() - start - 6.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                        let text = ui.painter().layout_job(job);
                        ui.painter().galley(egui::pos2(start, row.center().y - text.size().y / 2.0), text, p.text);
                        let over = ui.rect_contains_pointer(x);
                        icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), if over { p.bad } else { p.weak });
                        if over && ui.input(|i| i.pointer.primary_clicked()) {
                            drop_at = Some(i);
                        }
                        resp.on_hover_text(path);
                        ui.painter().hline(row.x_range(), row.bottom(), stroke);
                    }
                });
                let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), DIALOG_ROW_H), egui::Sense::click());
                let c = if resp.hovered() { p.text } else { p.weak };
                icons::paint(ui.painter(), Icon::FolderPlus, egui::Rect::from_center_size(egui::pos2(row.left() + 19.0, row.center().y), egui::vec2(20.0, 20.0)), c);
                ui.painter().text(egui::pos2(row.left() + 38.0, row.center().y), egui::Align2::LEFT_CENTER, tr("Add folder"), egui::TextStyle::Body.resolve(ui.style()), p.text);
                add = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            }
        });
        (drop_at, add)
    }

    /// Asks for folders on this computer and adds the ones not there yet.
    fn pick_project_folders(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title(tr("Choose project folders"));
        if let Some(home) = dirs::home_dir() {
            dialog = dialog.set_directory(home);
        }
        if let Some(dirs) = dialog.pick_folders() {
            for dir in dirs {
                let d = dir.to_string_lossy().into_owned();
                if !self.add_paths.contains(&d) {
                    self.add_paths.push(d);
                }
            }
        }
    }

    /// Create (or Save) and Cancel.
    fn project_buttons(&mut self, ui: &mut egui::Ui, p: &theme::Palette, heading: &str, editing: &Option<String>, close: &mut bool) {
        let stroke = egui::Stroke::new(1.0, p.line);
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), DIALOG_BUTTON_H), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().button_padding.x = 14.0;
            let ok = !self.add_paths.is_empty();
            let (fill, color) = if ok { (p.text, p.card) } else { (p.bubble, p.weak) };
            let btn = ui.add(egui::Button::new(RichText::new(if editing.is_some() { tr("Save") } else { heading }).color(color).bold()).fill(fill).stroke(egui::Stroke::NONE).corner_radius(8).min_size(egui::vec2(84.0, DIALOG_BUTTON_H)).sense(if ok { egui::Sense::click() } else { egui::Sense::hover() }));
            if ok && btn.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                // one project, however many folders it has
                let mut paths = std::mem::take(&mut self.add_paths).into_iter().map(|d| d.trim().trim_end_matches('/').to_string());
                let mut pr = self.add_project.clone();
                pr.id = editing.clone().unwrap_or_else(new_id);
                pr.path = paths.next().unwrap_or_default();
                pr.extra = paths.collect();
                if pr.name.trim().is_empty() {
                    pr.name = pr.path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("project").to_string();
                }
                if let Some(old) = self.state.projects.iter_mut().find(|p| Some(&p.id) == editing.as_ref()) {
                    *old = pr;
                } else {
                    // the new project is where the next thread goes
                    self.draft.new_project = Some(pr.id.clone());
                    self.state.projects.push(pr);
                }
                self.dirty = true;
                *close = true;
            }
            if ui.add(egui::Button::new(RichText::new(tr("Cancel")).color(p.text)).fill(p.card).stroke(stroke).corner_radius(8).min_size(egui::vec2(64.0, DIALOG_BUTTON_H))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                *close = true;
            }
        });
    }
    pub(super) fn restore_dialog(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some((_, _, label)) = &self.confirm_restore else { return };
        if scrim(ctx, "restore_scrim") {
            actions.push(Action::CancelRestore);
        }
        egui::Window::new(tr("Restore files?")).order(egui::Order::Foreground).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(trf("Put the working tree back to \u{201c}{}\u{201d}.", &[label]));
            ui.label(tr("Edited files are rewritten and files created since are deleted. A safety checkpoint is taken first, so this can be undone."));
            ui.horizontal(|ui| {
                if primary_button(ui, tr("Restore"), true, &palette_of(ctx)) {
                    actions.push(Action::ConfirmRestore);
                }
                if ui.button(tr("Cancel")).clicked() {
                    actions.push(Action::CancelRestore);
                }
            });
        });
    }

    pub(super) fn question_dialog(&mut self, ctx: &egui::Context, id: &str) {
        let Some(thread) = self.state.thread(id) else { return };
        let live = self.live_questions.get(id).and_then(|q| q.front());
        let (title, options) = if let Some(q) = live {
            (q.title.as_str(), q.options.iter().map(String::as_str).collect())
        } else {
            let Some((text, updated)) = self.questions.get(id) else { return };
            if thread.busy && updated.elapsed() < Duration::from_millis(650) {
                ctx.request_repaint_after(Duration::from_millis(650).saturating_sub(updated.elapsed()));
                return;
            }
            let Some(prompt) = choice_prompt(text) else { return };
            prompt
        };
        let mut answer = None;
        let mut cancel = false;
        let dialog = egui::Modal::new(ui_key(("question", id))).show(ctx, |ui| {
            let p = theme::pal(ui);
            ui.set_width((ctx.content_rect().width() - 64.0).clamp(120.0, 420.0));
            ui.spacing_mut().item_spacing.y = 8.0;
            egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.65).show(ui, |ui| {
                ui.label(RichText::new(title).strong().size(17.0).color(p.text));
                if thread.busy && live.is_none() {
                    ui.label(RichText::new(tr("Your choice will be sent after this turn.")).color(p.weak));
                }
                for option in options {
                    let button = egui::Button::new(RichText::new(option).color(p.text)).wrap()
                        .fill(p.bubble).corner_radius(9).min_size(egui::vec2(ui.available_width(), 40.0));
                    if ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        answer = Some(option.to_owned());
                    }
                }
            });
            cancel = ui.button(tr("Cancel")).clicked();
        });
        if !cancel && !dialog.should_close() && answer.is_none() {
            return;
        }
        if let Some(q) = self.live_questions.get_mut(id).and_then(|q| q.pop_front()) {
            if let Some(text) = answer {
                let _ = q.reply.send(text);
            }
            ctx.request_repaint();
            return;
        }
        self.questions.remove(id);
        if let Some(text) = answer {
            self.queue.entry(id.to_owned()).or_default().insert(0, (text, Vec::new()));
            ctx.request_repaint();
        }
    }
}

const DIALOG_ROW_H: f32 = 38.0;
const DIALOG_BUTTON_H: f32 = 32.0;

/// The title of the dialog and its close cross.
fn project_dialog_title(ui: &mut egui::Ui, p: &theme::Palette, heading: &str, close: &mut bool) {
        // title and close
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(RichText::new(heading).size(17.0).bold());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(r.center(), egui::vec2(14.0, 14.0)), if resp.hovered() { p.text } else { p.weak });
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    *close = true;
                }
            });
        });
}

/// "Source folders" on the left, where they live on the right.
fn source_folders_header(ui: &mut egui::Ui, p: &theme::Palette) {
        // "Source folders" on the left, where they live on the right
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Source folders")).bold());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(tr("This computer")).size(13.0).color(p.weak));
                let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 16.0), egui::Sense::hover());
                let st = egui::Stroke::new(1.4, p.weak);
                let screen = egui::Rect::from_min_max(egui::pos2(r.left() + 3.0, r.top() + 1.5), egui::pos2(r.right() - 3.0, r.bottom() - 4.5));
                ui.painter().rect_stroke(screen, 2.0, st, egui::StrokeKind::Inside);
                ui.painter().hline(r.left()..=r.right(), r.bottom() - 1.5, st);
            });
        });
}

//! The explorer tree of a project folder.

use super::*;
use crate::theme::Tip;

const INDENT_WIDTH: f32 = 14.0;
const ICON_CENTER: f32 = 16.0;

/// What drawing a folder's tree needs besides the folder itself.
struct TreeCx<'a> {
    /// The file open in the editor, which is highlighted.
    active: Option<PathBuf>,
    /// The file clicked this frame, opened once the tree is drawn.
    open: Option<PathBuf>,
    scm: &'a crate::scm::Scm,
    p: &'a Palette,
}

impl CodeView {
    /// The explorer: the folder tree of each project folder, rows that open files. With one folder
    /// its entries sit at the top; with several, each folder is a row that folds open and shut.
    pub fn explorer(&mut self, ui: &mut egui::Ui, roots: &[PathBuf], scm: &crate::scm::Scm, p: &Palette) {
        let mut cx = TreeCx { active: self.tabs.get(self.active).map(|t| t.path.clone()), open: None, scm, p };
        self.roots = roots.to_vec();
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let [root] = roots {
                self.tree(ui, root, 0, &mut cx);
                return;
            }
            for root in roots {
                let shut = self.collapsed_roots.contains(root);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 28.0), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(root.display().to_string());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
                }
                icons::paint(ui.painter(), if shut { Icon::ChevronRight } else { Icon::ChevronDown }, egui::Rect::from_center_size(egui::pos2(rect.left() + ICON_CENTER, rect.center().y), egui::vec2(14.0, 14.0)), p.weak);
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string());
                ui.painter().text(egui::pos2(rect.left() + 32.0, rect.center().y), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), p.text);
                if resp.clicked() && !self.collapsed_roots.remove(root) {
                    self.collapsed_roots.insert(root.clone());
                }
                if !shut {
                    self.tree(ui, root, 1, &mut cx);
                }
            }
        });
        if let Some(path) = cx.open {
            self.open(&path);
        }
    }

    /// Draw a folder's entries and report whether a visible descendant is hovered.
    fn tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize, cx: &mut TreeCx) -> bool {
        let p = cx.p;
        if !self.listings.contains_key(dir) {
            // the folder as it is before it is read: a change after that shows up as one
            self.watch.note_dir(dir);
        }
        let entries = self.listings.entry(dir.to_path_buf()).or_insert_with(|| std::rc::Rc::new(list_dir(dir))).clone();
        let start = ui.next_widget_position();
        let mut branch_hovered = false;
        for e in entries.iter() {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(160.0), 28.0), egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let revealed = self.reveal.as_deref() == Some(e.path.as_path());
            if revealed && self.reveal_scroll {
                self.reveal_scroll = false;
                resp.scroll_to_me(Some(egui::Align::Center));
            }
            let selected = revealed || cx.active.as_deref() == Some(e.path.as_path());
            // egui keeps the last interaction position for the frame the pointer leaves.
            let hovered = resp.hovered() && ui.input(|input| input.pointer.has_pointer());
            branch_hovered |= hovered;
            if selected {
                ui.painter().rect_filled(rect, 6.0, p.bubble);
            } else if hovered {
                ui.painter().rect_filled(rect, 6.0, p.bubble.gamma_multiply(0.6));
            }
            let icon_x = rect.left() + ICON_CENTER + depth as f32 * INDENT_WIDTH;
            let icon_center = egui::pos2(icon_x, rect.center().y);
            let open_dir = e.dir && self.expanded.contains(&e.path);
            if e.dir {
                icons::paint(ui.painter(), if open_dir { Icon::ChevronDown } else { Icon::ChevronRight }, egui::Rect::from_center_size(icon_center, egui::vec2(14.0, 14.0)), p.weak);
            }
            if !e.dir {
                paint_file_icon_sized(ui.painter(), &e.name, icon_center, p, 24.0);
            }
            let deco = cx.scm.decoration(&e.path, e.dir);
            let dark = p.bg.r() < 128;
            let name_color = deco.map_or(p.text, |(k, _)| k.color(dark));
            let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - if deco.is_some() { 22.0 } else { 4.0 }, rect.max.y)));
            clip.text(egui::pos2(icon_x + 16.0, rect.center().y), egui::Align2::LEFT_CENTER, &e.name, egui::FontId::proportional(14.0), name_color);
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
                self.reveal = None;
                if e.dir {
                    if !self.expanded.remove(&e.path) {
                        self.expanded.insert(e.path.clone());
                    }
                } else {
                    cx.open = Some(e.path.clone());
                }
            }
            let mut pending = None;
            let mut paste: Option<PathBuf> = None;
            resp.context_menu(|ui| {
                crate::theme::menu_look(ui);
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
                if !e.dir && ui.button(tr("Open in a window")).clicked() {
                    crate::ui::file_menu::request(ui.ctx(), crate::ui::file_menu::FileCmd::OpenWindow(e.path.clone()));
                    ui.close();
                }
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
                branch_hovered |= self.tree(ui, &e.path, depth + 1, cx);
            }
        }
        if branch_hovered && depth > 0 {
            let x = start.x + ICON_CENTER + (depth - 1) as f32 * INDENT_WIDTH;
            let end = ui.next_widget_position().y;
            let stroke = egui::Stroke::new(1.0, p.weak.gamma_multiply(0.35));
            ui.painter().vline(x, start.y..=end, stroke);
        }
        branch_hovered
    }
}

//! A file shown in the side pane: text, Word and Excel as text, pictures as pictures.

use super::*;

/// How much of a file is read to show it; more is cut.
const MAX_READ: u64 = 2 << 20;

pub(super) enum Body {
    Lines(Vec<String>),
    Image,
    /// Source and text files: the editor shows it (tab of `App::code`), with colours.
    Code,
    /// Nothing to show, and why.
    Nothing(String),
}

pub(super) struct SideFile {
    pub path: std::path::PathBuf,
    pub name: String,
    pub body: Body,
    pub cut: bool,
}

impl SideFile {
    pub fn load(path: &std::path::Path) -> SideFile {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        let (body, cut) = Self::read(path);
        SideFile { path: path.to_path_buf(), name, body, cut }
    }

    fn read(path: &std::path::Path) -> (Body, bool) {
        if is_image_path(path) {
            return (Body::Image, false);
        }
        if crate::doctext::kind(path).is_some() {
            return match crate::doctext::extract(path) {
                Ok(text) => (Body::Lines(text.lines().map(String::from).collect()), false),
                Err(e) => (Body::Nothing(e), false),
            };
        }
        use std::io::Read;
        let Ok(file) = std::fs::File::open(path) else { return (Body::Nothing(tr("The file cannot be read.").to_string()), false) };
        let mut bytes = Vec::new();
        if file.take(MAX_READ + 1).read_to_end(&mut bytes).is_err() {
            return (Body::Nothing(tr("The file cannot be read.").to_string()), false);
        }
        let cut = bytes.len() as u64 > MAX_READ;
        bytes.truncate(MAX_READ as usize);
        // a cut can land inside a character: drop the broken end
        let text = match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(e) if cut && e.utf8_error().valid_up_to() + 4 > e.as_bytes().len() => String::from_utf8_lossy(&e.as_bytes()[..e.utf8_error().valid_up_to()]).into_owned(),
            Err(_) => return (Body::Nothing(tr("This kind of file cannot be shown here. Open it with its own app.").to_string()), false),
        };
        (Body::Lines(text.lines().map(String::from).collect()), cut)
    }
}

impl App {
    /// The side pane's file: its name and path, the buttons that hand it to other apps, and its content.
    pub(super) fn side_file_body(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        if self.side_file.as_ref().is_some_and(|f| matches!(f.body, Body::Code)) {
            self.side_code_body(ui, &p);
            return;
        }
        let Some(file) = &self.side_file else { return };
        let (path, name) = (file.path.clone(), file.name.clone());
        // in a window of its own the title bar carries the name and the buttons, the status bar the path
        if !self.in_file_win {
            let mut pop = false;
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pop = self.pop_out_button(ui);
                    self.file_buttons(ui, &p, true);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&name).size(14.0).bold()).truncate());
                    });
                });
            });
            if pop {
                self.pop_out_file();
                return;
            }
            ui.add(egui::Label::new(RichText::new(path.display().to_string()).small().color(p.weak)).truncate());
        }
        ui.add_space(6.0);
        let Some(file) = &self.side_file else { return };
        if file.cut {
            ui.label(RichText::new(tr("Only the start of the file is shown.")).small().color(p.weak));
        }
        match &file.body {
            Body::Code => {}
            Body::Nothing(why) => {
                ui.label(RichText::new(why).color(p.weak));
            }
            Body::Image => match artifact_texture(ui.ctx(), &file.path) {
                Some(tex) => {
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        let size = tex.size_vec2();
                        let scale = (ui.available_width() / size.x).min(1.0);
                        ui.add(egui::Image::new(&tex).fit_to_exact_size(size * scale).corner_radius(8));
                    });
                }
                None => {
                    ui.label(RichText::new(tr("The picture cannot be shown.")).color(p.weak));
                }
            },
            Body::Lines(lines) => {
                let font = egui::FontId::monospace(13.0);
                let row_h = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
                let digits = lines.len().to_string().len();
                egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, row_h, lines.len(), |ui, range| {
                    for n in range {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(RichText::new(format!("{:>w$}", n + 1, w = digits)).font(font.clone()).color(p.weak.gamma_multiply(0.7)));
                            ui.add(egui::Label::new(RichText::new(&lines[n]).font(font.clone())).wrap_mode(egui::TextWrapMode::Extend));
                        });
                    }
                });
            }
        }
    }

    /// Read again and hand to the file's own app: the buttons of the file's header, or of its window's title bar
    /// (laid out right to left). `notice`: say why a file with unsaved changes cannot be read again.
    pub(super) fn file_buttons(&mut self, ui: &mut egui::Ui, p: &theme::Palette, notice: bool) {
        let Some(file) = &self.side_file else { return };
        let (path, code) = (file.path.clone(), matches!(file.body, Body::Code));
        let dirty = code && self.code.is_dirty(&path);
        let refresh = ui.add_enabled_ui(!dirty, |ui| icons::button(ui, Icon::Refresh, tr("Refresh"), false, p)).inner;
        if refresh.clicked() {
            if code {
                self.code.reload(&path);
            } else {
                self.side_file = Some(SideFile::load(&path));
            }
        }
        if dirty && notice {
            ui.label(RichText::new(tr("Unsaved changes: save before refreshing.")).small().color(p.weak));
        }
        if ui.add(egui::Button::new(RichText::new(tr("Open with default app")).small())).clicked() {
            crate::code::open_external(&path, false);
        }
    }

    /// A code file in the side pane: the code editor, as in the code view (colours, find, save).
    fn side_code_body(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let Some(path) = self.side_file.as_ref().map(|f| f.path.clone()) else { return };
        // the editor shows its active tab: the file's. A tab closed in the editor ends the side tab.
        let Some(i) = self.code.tabs.iter().position(|t| t.path == path) else {
            self.close_tab(Pane::File);
            return;
        };
        self.code.active = i;
        if !self.in_file_win {
            let mut pop = false;
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pop = self.pop_out_button(ui);
                    self.file_buttons(ui, p, true);
                });
            });
            if pop {
                self.pop_out_file();
                return;
            }
        }
        let roots: Vec<std::path::PathBuf> = self.state.projects.iter().flat_map(|pr| pr.roots()).map(std::path::PathBuf::from).filter(|r| path.starts_with(r)).collect();
        self.code.inline_on = false;
        self.code.editor(ui, &roots, p);
        self.code.dialogs(ui.ctx(), p);
        // "Add to chat" in the editor's menu: the selection goes into the message box
        if let Some(piece) = self.code.to_chat.take() {
            self.insert_code_into_chat(piece);
        }
    }

    /// Puts a piece of code from the editor into the message box as a chip (`name:29-31`) and gives the
    /// box the keyboard. The code itself goes with the message when it is sent (see `snippet_text`).
    pub(super) fn insert_code_into_chat(&mut self, piece: crate::code::ToChat) {
        if !self.draft.snippets.iter().any(|s| s.path == piece.path && (s.first, s.last) == (piece.first, piece.last)) {
            self.draft.snippets.push(piece);
        }
        self.focus_box = true;
    }

    /// A piece of code from the box as the message carries it (see `attachments::Snippet`): the path as the
    /// agent should read it, from the project folder when it is in one.
    pub(super) fn snippet_of(&self, s: &crate::code::ToChat) -> crate::runtime::attachments::Snippet {
        let rel = self.state.projects.iter().flat_map(|p| p.roots()).find_map(|r| s.path.strip_prefix(&r).ok().map(|p| p.to_path_buf()));
        let shown = rel.as_deref().unwrap_or(&s.path).display().to_string();
        crate::runtime::attachments::Snippet { shown, path: s.path.display().to_string(), first: s.first, last: s.last, lang: s.lang.clone(), code: s.text.clone() }
    }

    /// The chips of a message that is taken back into the box (an edit, a resend): its pieces of code.
    pub(super) fn snippets_of_text(text: &str) -> Vec<crate::code::ToChat> {
        crate::runtime::attachments::snippets(text)
            .into_iter()
            .map(|s| {
                let path = std::path::PathBuf::from(&s.path);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                crate::code::ToChat { path, name, lang: s.lang, first: s.first, last: s.last, text: s.code }
            })
            .collect()
    }

    /// How the side pane shows a file: pictures and Word/Excel as they are read, anything else in the editor
    /// when it takes it (else as text, or not at all).
    fn side_view_of(&mut self, path: &std::path::Path) -> SideFile {
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let plain = is_image_path(path) || matches!(crate::doctext::kind(path), Some(crate::doctext::Kind::Word | crate::doctext::Kind::Excel)) || matches!(ext.as_str(), "doc" | "xls");
        if !plain {
            // the editor keeps what it opened as a tab; the conversation stays in front in the code view
            self.code.open(path);
            self.code.file_front = false;
            self.code.notice = None;
            if self.code.tabs.iter().any(|t| t.path == path) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return SideFile { path: path.to_path_buf(), name, body: Body::Code, cut: false };
            }
        }
        SideFile::load(path)
    }

    /// The file in front of the user: the editor's when it shows, else the side pane's when its tab does.
    pub(super) fn front_file(&self) -> Option<std::path::PathBuf> {
        if self.state.code_mode {
            return self.code.file_front.then(|| self.code.tabs.get(self.code.active).map(|t| t.path.clone())).flatten();
        }
        (self.pane_open && self.file_open && self.active == Pane::File).then(|| self.side_file.as_ref().map(|f| f.path.clone())).flatten()
    }

    /// Carries out what a file's menu asked for.
    pub(super) fn on_file_cmd(&mut self, cmd: file_menu::FileCmd) {
        use file_menu::FileCmd;
        match cmd {
            FileCmd::OpenSide(path) => {
                // the side pane belongs to a conversation; without one (or in the code view) the editor is the side
                if self.state.code_mode || self.state.selected.as_ref().is_none_or(|s| self.state.thread(s).is_none()) {
                    self.state.code_mode = true;
                    self.code.open(&path);
                    self.dirty = true;
                    return;
                }
                self.side_file = Some(self.side_view_of(&path));
                // a file window takes the new file itself
                if let Some(w) = self.file_win.as_mut() {
                    w.focus = true;
                    return;
                }
                self.show_tab(Pane::File);
            }
            FileCmd::OpenWindow(path) => {
                // the editor's front tab and what it shows stay as they are: the window has its own file
                let (front, active) = (self.code.file_front, self.code.active);
                let view = self.side_view_of(&path);
                let is_code = matches!(view.body, Body::Code);
                self.side_file = Some(view);
                if is_code {
                    self.code.file_front = front;
                    if active < self.code.tabs.len() && self.code.tabs.get(active).is_some_and(|t| t.path != path) {
                        self.code.active = active;
                    }
                }
                match self.file_win.as_mut() {
                    Some(w) => w.focus = true,
                    None => {
                        self.pop_out_file();
                        if let Some(w) = self.file_win.as_mut() {
                            w.focus = true;
                        }
                    }
                }
                self.dirty = true;
            }
            FileCmd::OpenAt(path, line) => {
                self.on_file_cmd(FileCmd::OpenSide(path.clone()));
                // 只有作为代码标签页打开的文件才有行可跳（图片等没有）
                if self.code.tabs.iter().any(|t| t.path == path) {
                    let front = self.code.file_front;
                    self.code.open_at_line(&path, line);
                    self.code.file_front = front;
                }
            }
            FileCmd::RevealInExplorer(path) => {
                let Some(project) = self.state.projects.iter().find(|p| p.roots().iter().any(|r| path.starts_with(r))).map(|p| p.id.clone()) else { return };
                self.code.project = Some(project.clone());
                self.code.set_project(Some(project));
                self.code.reveal(&path);
                self.state.code_mode = true;
                self.show_sidebar();
                self.dirty = true;
            }
        }
    }
}

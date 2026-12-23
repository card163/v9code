//! File operations from the explorer (new, rename, delete, paste) and their dialogs.

use super::*;

impl CodeView {
    /// Starts creating, renaming or deleting; `dialogs` asks for the name or the go-ahead.
    pub fn begin(&mut self, op: FileOp) {
        self.op_text = if let FileOp::Rename(p) = &op { p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { String::new() };
        self.op_error = None;
        self.op_focus = true;
        self.op = Some(op);
    }

    pub(super) fn explain(e: &str) -> String {
        match e {
            "Enter a name" | "A name cannot contain slashes" => tr(e).to_string(),
            _ => match e.strip_suffix(" already exists") {
                Some(n) => trf("{} already exists", &[n]),
                None => e.to_string(),
            },
        }
    }

    /// The dialog of the operation under way.
    pub fn dialogs(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(op) = self.op.clone() else { return };
        let title = match &op {
            FileOp::NewFile(_) => tr("New file"),
            FileOp::NewDir(_) => tr("New folder"),
            FileOp::Rename(_) => tr("Rename"),
            FileOp::Delete(_) => tr("Delete"),
        };
        let delete = matches!(op, FileOp::Delete(_));
        let (mut go, mut cancel) = (false, false);
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(320.0);
            if let FileOp::Delete(path) = &op {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ui.label(trf(if path.is_dir() { "Delete {} and everything in it? This cannot be undone." } else { "Delete {}? This cannot be undone." }, &[&name]));
            } else {
                let r = crate::theme::input(ui, egui::TextEdit::singleline(&mut self.op_text).desired_width(f32::INFINITY).hint_text(tr("Name")));
                if self.op_focus {
                    r.request_focus();
                    self.op_focus = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    go = true;
                }
            }
            if let Some(e) = &self.op_error {
                ui.label(RichText::new(e).color(p.bad));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if crate::ui::dialog_button(ui, if delete { tr("Delete") } else { tr("OK") }, true).clicked() {
                    go = true;
                }
                if crate::ui::dialog_button(ui, tr("Cancel"), true).clicked() {
                    cancel = true;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        if cancel {
            self.op = None;
        } else if go {
            self.run_op(op);
        }
    }

    pub(super) fn run_op(&mut self, op: FileOp) {
        let name = self.op_text.clone();
        let result: Result<(), String> = match op {
            FileOp::NewFile(dir) => edit::create_file(&dir, &name).map(|f| {
                self.expanded.insert(dir);
                self.listings.clear();
                self.open(&f);
            }),
            FileOp::NewDir(dir) => edit::create_dir(&dir, &name).map(|d| {
                self.expanded.insert(dir);
                self.expanded.insert(d);
                self.listings.clear();
            }),
            FileOp::Rename(path) => edit::rename(&path, &name).map(|new| self.moved(&path, &new)),
            FileOp::Delete(path) => edit::delete(&path).map(|()| self.removed(&path)),
        };
        match result {
            Ok(()) => {
                self.op = None;
                self.op_error = None;
            }
            Err(e) => self.op_error = Some(Self::explain(&e)),
        }
    }

    /// Puts the copied or cut file into `dir`, under a free name.
    pub(super) fn paste_into(&mut self, dir: &Path) {
        let Some((src, cut)) = self.clip.clone() else { return };
        let Some(name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        if dir.starts_with(&src) {
            self.notice = Some(tr("Cannot paste a folder into itself").to_string());
            return;
        }
        let mut dest = dir.join(&name);
        if cut && dest == src {
            return;
        }
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (name.clone(), String::new()),
        };
        let mut n = 1;
        while dest.exists() {
            let suffix = if n == 1 { " copy".to_string() } else { format!(" copy {n}") };
            dest = dir.join(format!("{stem}{suffix}{ext}"));
            n += 1;
        }
        let result = if cut { std::fs::rename(&src, &dest) } else { copy_recursive(&src, &dest) };
        match result {
            Ok(()) => {
                if cut {
                    self.moved(&src, &dest);
                    self.clip = None;
                }
                self.expanded.insert(dir.to_path_buf());
                self.listings.clear();
                self.notice = None;
            }
            Err(e) => self.notice = Some(e.to_string()),
        }
    }

    /// Tabs and open folders that were at `old` are now at `new`.
    pub(super) fn moved(&mut self, old: &Path, new: &Path) {
        for t in &mut self.tabs {
            if let Ok(rest) = t.path.strip_prefix(old) {
                t.path = if rest.as_os_str().is_empty() { new.to_path_buf() } else { new.join(rest) };
                t.lang = Lang::of(&t.path);
            }
        }
        self.expanded = self.expanded.drain().map(|p| match p.strip_prefix(old) {
            Ok(rest) => new.join(rest),
            Err(_) => p,
        }).collect();
        self.listings.clear();
    }

    /// Tabs under `path` are closed, whatever they held.
    pub(super) fn removed(&mut self, path: &Path) {
        let before = self.tabs.len();
        self.tabs.retain(|t| !t.path.starts_with(path));
        if self.tabs.len() != before {
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
        self.expanded.retain(|p| !p.starts_with(path));
        self.listings.clear();
    }
}

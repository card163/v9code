//! Keeps what the editor shows in step with the disk: the folders of the explorer and the open
//! files are looked at once a second (a few `stat` calls), and a change made by another program
//! is taken in. No watcher thread: nothing to start, stop or lose events in.

use std::time::{Duration, SystemTime};

use super::*;

/// A file's time of change and size.
pub(super) type Stamp = (Option<SystemTime>, u64);

pub(super) fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok(), m.len()))
}

/// When a folder's entries last changed (adding, removing and renaming move it).
fn dir_stamp(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).ok()?.modified().ok()
}

#[derive(Default)]
pub(super) struct Watch {
    checked: f64,
    /// The folders whose listing the explorer keeps, as they were when it was read.
    dirs: HashMap<PathBuf, Option<SystemTime>>,
}

impl Watch {
    pub(super) fn note_dir(&mut self, dir: &Path) {
        self.dirs.insert(dir.to_path_buf(), dir_stamp(dir));
    }
}

impl CodeView {
    /// Called every frame of code mode: looks at the disk about once a second.
    pub fn watch_disk(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_secs(1));
        let now = ctx.input(|i| i.time);
        if now - self.watch.checked >= 1.0 {
            self.watch.checked = now;
            self.check_disk();
        }
    }

    /// One look: folders that changed lose their listing (the explorer reads them again), files
    /// that changed are read again, or flagged when the tab has changes of its own.
    pub(super) fn check_disk(&mut self) {
        let listed: Vec<PathBuf> = self.listings.keys().cloned().collect();
        self.watch.dirs.retain(|d, _| self.listings.contains_key(d));
        for dir in listed {
            match self.watch.dirs.get(&dir).copied() {
                None => self.watch.note_dir(&dir),
                Some(was) if was != dir_stamp(&dir) => {
                    self.listings.remove(&dir);
                    self.watch.dirs.remove(&dir);
                }
                _ => {}
            }
        }
        for i in 0..self.tabs.len() {
            let path = self.tabs[i].path.clone();
            let Some(now) = stamp(&path) else {
                let t = &mut self.tabs[i];
                if !t.deleted {
                    (t.deleted, t.deleted_ack) = (true, false);
                }
                continue;
            };
            let t = &mut self.tabs[i];
            let came_back = t.deleted;
            (t.deleted, t.deleted_ack) = (false, false);
            if t.disk == Some(now) && !came_back {
                continue;
            }
            if t.dirty() {
                // not ours to overwrite: the tab says so and the user chooses
                t.disk = Some(now);
                t.external = true;
            } else {
                self.reload_tab(i);
            }
        }
    }

    /// Reads tab `i` again from disk, keeping its caret and scroll. A file that cannot be read keeps its text.
    pub(super) fn reload_tab(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        let now = stamp(&t.path);
        match OpenFile::load(&t.path) {
            Ok(mut fresh) if fresh.text != t.text || t.dirty() => {
                fresh.caret_at = t.caret_at;
                fresh.restore_caret = Some(t.caret_at).filter(|c| *c > 0);
                fresh.scroll_y = t.scroll_y;
                fresh.restore_scroll = Some(t.scroll_y).filter(|y| *y > 0.0);
                fresh.markdown_mode = t.markdown_mode;
                *t = fresh;
            }
            // the same text under a new time (a touch, or a save by another program of what we hold)
            _ => {
                t.disk = now;
                t.external = false;
            }
        }
    }

    /// The strip under the breadcrumbs when the file of the tab changed or went away on disk.
    pub(super) fn disk_banner(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(file) = self.tabs.get(self.active) else { return };
        let gone = file.deleted && !file.deleted_ack;
        if !gone && !file.external {
            return;
        }
        enum Do {
            Reload,
            Keep,
            Close,
        }
        let mut act = None;
        egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(8).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(if gone { tr("This file was deleted on disk.") } else { tr("This file changed on disk, and so did your copy.") }).small().color(p.text));
                if gone {
                    if ui.small_button(tr("Close tab")).clicked() {
                        act = Some(Do::Close);
                    }
                    if ui.small_button(tr("Keep it open")).clicked() {
                        act = Some(Do::Keep);
                    }
                } else {
                    if ui.small_button(tr("Reload from disk")).clicked() {
                        act = Some(Do::Reload);
                    }
                    if ui.small_button(tr("Keep mine")).clicked() {
                        act = Some(Do::Keep);
                    }
                }
            });
        });
        ui.add_space(4.0);
        let i = self.active;
        match act {
            Some(Do::Close) => self.close(i),
            Some(Do::Reload) => {
                // the copy of the tab is given up for what is on disk
                self.tabs[i].saved = String::new();
                self.tabs[i].text = String::new();
                self.reload_tab(i);
            }
            Some(Do::Keep) => {
                let t = &mut self.tabs[i];
                if gone {
                    // the text is all that is left: it counts as unsaved, so that Cmd+S writes it again
                    t.deleted_ack = true;
                    t.saved = if t.text.is_empty() { "\0".into() } else { String::new() };
                } else {
                    t.external = false;
                }
            }
            None => {}
        }
    }
}

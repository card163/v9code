//! The side pane's file in a window of its own, snapped to the left or right edge of the main window and as
//! high as it. egui reports no "the user is dragging" event, so the window's position is polled: a window that
//! sits at its dock position is held there (it follows the main window and takes its height); one the user
//! pulls away becomes free, and snaps again when it rests near an edge of the main window.

use super::*;
use std::time::{Duration, Instant};

/// How near (points) a free window must come to an edge of the main window to snap to it.
const SNAP: f32 = 40.0;
/// How long a free window must rest before it snaps.
const REST: Duration = Duration::from_millis(350);
/// Frames after a move command in which the window's position is not judged (the system applies it late).
const SETTLE: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Side {
    Left,
    Right,
}

pub(super) struct FileWin {
    side: Side,
    docked: bool,
    /// The inner width the user wants; the height is the main window's.
    width: f32,
    /// Where and how large the window is made (only once, when it is created).
    init: Option<(egui::Pos2, egui::Vec2)>,
    settle: u8,
    last_main: Option<egui::Rect>,
    last_child: Option<egui::Rect>,
    still_since: Instant,
    /// Bring the window to the front (a new file was opened into it).
    pub focus: bool,
}

impl FileWin {
    pub fn new(side: Side) -> FileWin {
        FileWin { side, docked: true, width: 560.0, init: None, settle: SETTLE, last_main: None, last_child: None, still_since: Instant::now(), focus: false }
    }
}

#[derive(Default)]
struct Out {
    outer: Option<egui::Rect>,
    inner: Option<egui::Rect>,
    close: bool,
    back: bool,
    side: Option<Side>,
    embedded: bool,
}

/// Which edge of `main` the free window `c` is at, when it is near one and level with it.
fn snap_side(main: egui::Rect, c: egui::Rect) -> Option<Side> {
    let overlap = main.bottom().min(c.bottom()) - main.top().max(c.top());
    if overlap < main.height() * 0.5 {
        return None;
    }
    let (to_right, to_left) = ((c.left() - main.right()).abs(), (c.right() - main.left()).abs());
    if to_right <= SNAP && to_right <= to_left {
        Some(Side::Right)
    } else if to_left <= SNAP {
        Some(Side::Left)
    } else {
        None
    }
}

impl App {
    /// "Open in a window": the side pane's file leaves the pane for a window beside the main one.
    pub(super) fn pop_out_file(&mut self) {
        if self.side_file.is_none() || self.file_win.is_some() {
            return;
        }
        self.file_win = Some(FileWin::new(Side::Right));
        self.file_open = false;
        if self.active == Pane::File {
            if let Some(other) = [Pane::Changes, Pane::Terminal, Pane::Browser, Pane::Simulator, Pane::Source].into_iter().find(|p| self.is_open(*p)) {
                self.active = other;
            }
        }
        if !self.any_open() {
            self.pane_open = false;
        }
    }

    /// The small buttons of the file header that open the window.
    pub(super) fn pop_out_button(&mut self, ui: &mut egui::Ui) -> bool {
        !self.in_file_win && self.file_win.is_none() && ui.add(egui::Button::new(RichText::new(tr("Open in a window")).small())).clicked()
    }

    /// Shows the file window, when there is one, and keeps it at its dock. Called every frame by the root viewport.
    pub(super) fn file_window(&mut self, ctx: &egui::Context) {
        let Some(mut win) = self.file_win.take() else { return };
        if self.side_file.is_none() {
            return;
        }
        let main = ctx.input(|i| i.viewport().outer_rect);
        let id = egui::ViewportId::from_hash_of("v9-file-window");
        let title = self.side_file.as_ref().map(|f| f.name.clone()).unwrap_or_default();
        let (side0, width0) = (win.side, win.width);
        let (ipos, isize) = *win.init.get_or_insert_with(|| {
            let h = main.map_or(700.0, |m| m.height());
            let pos = main.map_or(egui::pos2(120.0, 80.0), |m| if side0 == Side::Right { m.right_top() } else { egui::pos2(m.left() - width0, m.top()) });
            (pos, egui::vec2(width0, h))
        });
        #[allow(unused_mut)]
        let mut builder = egui::ViewportBuilder::default().with_title(title).with_position(ipos).with_inner_size(isize).with_min_inner_size([360.0, 240.0]);
        // macOS: like the main window, no system title bar: the app draws its own with the buttons in it
        #[cfg(target_os = "macos")]
        {
            builder = builder.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false);
        }
        let mut out = Out::default();
        let cur = win.side;
        ctx.show_viewport_immediate(id, builder, |ui, class| {
            out.embedded = matches!(class, egui::ViewportClass::EmbeddedWindow);
            ui.ctx().input(|i| {
                let v = i.viewport();
                (out.outer, out.inner, out.close) = (v.outer_rect, v.inner_rect, v.close_requested());
            });
            if out.close {
                return;
            }
            self.in_file_win = true;
            self.file_window_ui(ui, cur, &mut out);
            self.in_file_win = false;
        });
        if out.close {
            self.close_tab(Pane::File);
            return;
        }
        if out.back {
            self.show_tab(Pane::File);
            return;
        }
        // the file was closed from inside (its editor tab ended)
        if self.side_file.is_none() {
            return;
        }
        if let Some(s) = out.side {
            win.side = s;
            win.docked = true;
            win.settle = 0;
        }
        if win.focus {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
            win.focus = false;
        }
        if let (false, Some(m), Some(c)) = (out.embedded, main, out.outer) {
            let now = Instant::now();
            let inner = out.inner.unwrap_or(c);
            let (deco_w, deco_h) = ((c.width() - inner.width()).max(0.0), (c.height() - inner.height()).max(0.0));
            let main_moved = win.last_main.is_none_or(|l| (l.min - m.min).abs().max_elem() > 0.5 || (l.size() - m.size()).abs().max_elem() > 0.5);
            // where the window belongs, and how large it is inside
            let target = |w: f32, side: Side| {
                let x = if side == Side::Right { m.right() } else { m.left() - (w + deco_w) };
                (egui::pos2(x, m.top()), egui::vec2(w, (m.height() - deco_h).max(200.0)))
            };
            if win.docked {
                if win.settle > 0 {
                    win.settle -= 1;
                } else if !main_moved {
                    if (inner.width() - win.width).abs() > 2.0 {
                        // the user made it wider or narrower: that is kept
                        win.width = inner.width().clamp(320.0, 1600.0);
                    } else if (c.min - target(win.width, win.side).0).abs().max_elem() > 3.0 {
                        // pulled away
                        win.docked = false;
                        win.still_since = now;
                    }
                }
                if win.docked {
                    let (pos, size) = target(win.width, win.side);
                    if (c.min - pos).abs().max_elem() > 1.0 || (inner.size() - size).abs().max_elem() > 1.0 {
                        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::OuterPosition(pos));
                        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::InnerSize(size));
                        win.settle = SETTLE;
                    }
                }
            } else {
                if win.last_child != Some(c) {
                    win.still_since = now;
                } else if now.duration_since(win.still_since) >= REST {
                    if let Some(side) = snap_side(m, c) {
                        win.side = side;
                        win.docked = true;
                        win.width = inner.width().clamp(320.0, 1600.0);
                        win.settle = 0;
                    }
                }
            }
            win.last_main = Some(m);
            win.last_child = Some(c);
        }
        // the child's moves do not repaint the main window: look again soon
        ctx.request_repaint_after(Duration::from_millis(80));
        self.file_win = Some(win);
    }
}

impl App {
    /// The window's content: the title bar (name, side, buttons), the file, and the status bar.
    fn file_window_ui(&mut self, ui: &mut egui::Ui, cur: Side, out: &mut Out) {
        let p = theme::pal(ui);
        let mac = cfg!(target_os = "macos");
        let Some((name, path, body_code)) = self.side_file.as_ref().map(|f| (f.name.clone(), f.path.clone(), matches!(f.body, side_file::Body::Code))) else { return };
        // the bar: under the window buttons on macOS (they sit at its left), below the system title bar elsewhere
        let bar = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: if mac { 80 } else { 12 }, right: 12, top: 0, bottom: 0 });
        egui::Panel::top("file_win_bar").exact_size(if mac { 40.0 } else { 34.0 }).frame(bar).show(ui, |ui| {
            if mac {
                // the whole strip drags the window
                let strip = egui::Rect::from_min_max(egui::pos2(ui.max_rect().left() - 80.0, ui.max_rect().top()), ui.max_rect().right_bottom());
                if ui.interact(strip, ui.make_persistent_id("file_win_drag"), egui::Sense::click_and_drag()).drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.add(egui::Button::new(RichText::new(tr("Back to the side panel")).small())).clicked() {
                    out.back = true;
                }
                for (s, label) in [(Side::Right, "Dock right"), (Side::Left, "Dock left")] {
                    if ui.add(egui::Button::new(RichText::new(tr(label)).small()).selected(cur == s)).clicked() {
                        out.side = Some(s);
                    }
                }
                self.file_buttons(ui, &p, false);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&name).size(14.0).bold()).truncate());
                });
            });
        });
        // the status bar: the path, and for code what the editor knows (language, line and column, problems)
        let status = egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(10, 0));
        let code_tab = if body_code { self.code.tabs.iter().position(|t| t.path == path) } else { None };
        let lines = self.side_file.as_ref().and_then(|f| if let side_file::Body::Lines(l) = &f.body { Some(l.len()) } else { None });
        let image = self.side_file.as_ref().is_some_and(|f| matches!(f.body, side_file::Body::Image));
        egui::Panel::bottom("file_win_status").exact_size(26.0).frame(status).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if let Some(i) = code_tab {
                    self.code.active = i;
                    if self.code.is_dirty(&path) {
                        ui.label(RichText::new(tr("Unsaved")).small().color(p.accent));
                    }
                    self.code.status_items(ui, &p);
                } else if let Some(n) = lines {
                    ui.label(RichText::new(trf("{} lines", &[&n.to_string()])).small().color(p.weak));
                } else if image {
                    ui.label(RichText::new(tr("Picture")).small().color(p.weak));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(path.display().to_string()).small().color(p.weak)).truncate());
                });
            });
        });
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 12, right: 12, top: 4, bottom: 8 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.side_file_body(ui));
    }
}

//! The top bar, navigation history and the layout rules of the panes.

use super::*;

impl App {
    /// Keeps the back/forward history of the threads that were open.
    pub(super) fn track_nav(&mut self) {
        let cur = self.state.selected.clone();
        if cur == self.nav_last {
            return;
        }
        if self.nav_moving {
            self.nav_moving = false;
        } else if let Some(id) = &cur {
            self.nav.truncate(self.nav_pos + 1);
            if self.nav.last() != Some(id) {
                self.nav.push(id.clone());
            }
            self.nav_pos = self.nav.len() - 1;
        }
        self.nav_last = cur;
    }

    /// Moves `step` threads back (-1) or forward (+1) in the history, skipping deleted ones.
    fn nav_target(&self, step: i32) -> Option<(usize, String)> {
        let mut at = self.nav_pos as i32 + step;
        while at >= 0 && (at as usize) < self.nav.len() {
            let id = &self.nav[at as usize];
            if self.state.thread(id).is_some() {
                return Some((at as usize, id.clone()));
            }
            at += step;
        }
        None
    }

    /// Sidebar toggle, back and forward: the first thing in the top strip, after the macOS window buttons.
    pub(super) fn nav_controls(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, p: &theme::Palette, margin: f32) {
        ui.spacing_mut().item_spacing.x = 4.0;
        if cfg!(windows) {
            window_caption(ui, margin);
        }
        if cfg!(target_os = "macos") {
            // macOS hides the real buttons in full screen until the pointer hits the top edge:
            // draw our own, so they stay in reach
            if ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                ui.add_space(12.0 - margin);
                let ctx = ui.ctx().clone();
                for (color, tip, cmd) in [
                    (egui::Color32::from_rgb(0xFF, 0x5F, 0x57), tr("Close"), Some(egui::ViewportCommand::Close)),
                    (egui::Color32::from_rgb(0xFE, 0xBC, 0x2E), "", None),
                    (egui::Color32::from_rgb(0x28, 0xC8, 0x40), tr("Exit full screen"), Some(egui::ViewportCommand::Fullscreen(false))),
                ] {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(12.0, 30.0), egui::Sense::click());
                    let c = egui::pos2(rect.center().x, rect.center().y);
                    let on = cmd.is_some();
                    ui.painter().circle_filled(c, 6.0, if on { color } else { p.weak.gamma_multiply(0.35) });
                    if on {
                        let r = r.on_hover_text(tip);
                        if r.clicked() {
                            ctx.send_viewport_cmd(cmd.unwrap());
                        }
                    }
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
            } else {
                ui.add_space(72.0 - margin);
            }
        }
        if icons::button(ui, Icon::Sidebar, tr("Toggle sidebar (Cmd+B)"), false, p).clicked() {
            self.sidebar_open = !self.sidebar_open;
        }
        for (step, icon, tip) in [(-1, Icon::ChevronLeft, tr("Back")), (1, Icon::ChevronRight, tr("Forward"))] {
            match self.nav_target(step) {
                Some((at, id)) => {
                    if icons::button(ui, icon, tip, false, p).clicked() {
                        self.nav_pos = at;
                        self.nav_moving = true;
                        actions.push(Action::Select(id));
                    }
                }
                None => {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                    icons::paint(ui.painter(), icon, rect, p.weak.gamma_multiply(0.4));
                }
            }
        }
    }

    /// The Chat / Code / Source control switch.
    pub(super) fn mode_tabs(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let mode = if self.state.scm_mode { 2 } else if self.state.code_mode { 1 } else { 0 };
        if let Some(m) = mode_switch(ui, mode, self.scm.change_count(), p) {
            self.state.code_mode = m == 1;
            self.state.scm_mode = m == 2;
            self.dirty = true;
        }
    }

    /// The strip along the top of the window: sidebar, back and forward, the Chat / Code /
    /// Source control switch, the thread's title and menu, and the panel buttons on the right.
    pub(super) fn topbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8, 0));
        egui::Panel::top("topbar").exact_size(BAR_HEIGHT).frame(frame).show(ui, |ui| {
            window_grab(ui);
            let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
            let chat = !self.state.scm_mode && !(self.state.code_mode && self.code.file_front);
            let pane_btn = !self.state.code_mode;
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // with the sidebar folded the controls stay here, beside the window buttons
                if !self.sidebar_open {
                    self.nav_controls(ui, actions, &p, 8.0);
                    ui.add_space(6.0);
                    self.mode_tabs(ui, &p);
                    ui.add_space(10.0);
                }
                // on the right: the side panel and export; the title takes what is left
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.state.code_mode {
                        // code mode: the conversation and the open files are tabs in this strip
                        if let Some(t) = selected.as_ref().filter(|_| chat).and_then(|id| self.state.thread(id)) {
                            if icons::button(ui, Icon::Share, tr("Export conversation"), false, &p).clicked() {
                                ui.ctx().copy_text(thread_markdown(t));
                            }
                        }
                        let title = selected.as_ref().and_then(|t| self.state.thread(t)).map(|t| t.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| tr("Chat").to_string());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| self.code.tab_strip(ui, &p, &title));
                        return;
                    }
                    let Some(id) = selected.as_ref().filter(|_| chat) else { return };
                    if pane_btn && icons::button(ui, Icon::PaneRight, tr("Side panel: changes and terminal"), self.pane_open, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    let share = icons::button(ui, Icon::Share, tr("Export conversation"), false, &p);
                    if share.clicked() {
                        if let Some(t) = self.state.thread(id) {
                            ui.ctx().copy_text(thread_markdown(t));
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = self.state.thread(id).map(|t| t.title.clone()).unwrap_or_default();
                        let more_w = 34.0;
                        // as tall as the buttons, so the title and the dots share one centre line
                        let w = (ui.available_width() - more_w).max(40.0);
                        ui.allocate_ui_with_layout(egui::vec2(w, 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(title).size(15.0)).truncate());
                        });
                        let more = icons::button(ui, Icon::More, tr("More"), false, &p);
                        egui::Popup::menu(&more).align(egui::RectAlign::BOTTOM_START).show(|ui| {
                            ui.set_min_width(180.0);
                            if ui.button(tr("Export conversation")).clicked() {
                                if let Some(t) = self.state.thread(id) {
                                    ui.ctx().copy_text(thread_markdown(t));
                                }
                                ui.close();
                            }
                            if ui.button(tr("Delete thread")).clicked() {
                                actions.push(Action::DeleteThread(id.clone()));
                                ui.close();
                            }
                        });
                    });
                });
            });
        });
    }

    /// Window rules: the conversation keeps a minimum width; the side pane gives way (closes) when
    /// the window gets too narrow for it; opening it widens the window to the right when the screen
    /// has room, else it pushes the conversation over, and when even that is too tight the pane
    /// fills the window.
    pub(super) fn layout_rules(&mut self, ctx: &egui::Context) {
        let screen_w = ctx.content_rect().width();
        let chat = !self.state.code_mode && !self.state.scm_mode;
        let side = if self.sidebar_open { self.side_w } else { 0.0 };
        if self.pane_open != self.prev_pane_open {
            self.prev_pane_open = self.pane_open;
            if self.pane_open {
                // not enough room beside the conversation: it folds away and the pane fills the window
                if chat && !self.pane_max && screen_w - side < CENTER_MIN + self.pane_w {
                    self.pane_max = true;
                }
            }
        }
        let t = if self.pane_max || !chat { self.pane_open as u8 as f32 } else { ctx.animate_bool_with_time(egui::Id::unique("pane_t"), self.pane_open, 0.2) };
        self.pane_t = t;
        if t > 0.0 && t < 1.0 {
            ctx.request_repaint();
        }
        // As the window narrows the conversation keeps its width: the right side (the pane, or the
        // explorer in code mode) folds first, then the sidebar. They come back, sidebar first, as
        // the window widens again (the pane is only opened by hand).
        let code = self.state.code_mode && !self.state.scm_mode;
        let narrowing = screen_w < self.last_screen_w - 0.5;
        let widening = screen_w > self.last_screen_w + 0.5;
        self.last_screen_w = screen_w;
        if self.sidebar_open {
            self.side_auto_folded = false;
        }
        let pane_shown = chat && self.pane_open && self.state.selected.is_some() && !self.pane_max;
        let explorer_shown = code && !self.explorer_folded;
        if narrowing && !self.pane_max && !(pane_shown && t < 1.0) {
            let mut side = side;
            let mut right = if pane_shown { self.pane_w } else if explorer_shown { self.code_w } else { 0.0 };
            if screen_w - side - right < CENTER_MIN - 2.0 && right > 0.0 {
                if pane_shown {
                    self.pane_open = false;
                    self.prev_pane_open = false;
                } else {
                    self.explorer_folded = true;
                }
                right = 0.0;
            }
            if screen_w - side - right < CENTER_MIN - 2.0 && self.sidebar_open {
                self.sidebar_open = false;
                self.side_auto_folded = true;
                self.side_gen += 1;
                side = 0.0;
            }
            let _ = side;
        }
        if widening && !self.pane_max {
            if self.side_auto_folded && screen_w - self.side_w >= CENTER_MIN + 20.0 {
                self.sidebar_open = true;
                self.side_auto_folded = false;
            } else if !self.side_auto_folded && code && self.explorer_folded {
                let side = if self.sidebar_open { self.side_w } else { 0.0 };
                if screen_w - side - self.code_w >= CENTER_MIN + 20.0 {
                    self.explorer_folded = false;
                }
            }
        }
        // the window never goes narrower than the conversation and its top bar need
        if (MIN_WINDOW_W - self.last_min_w).abs() > 0.5 {
            self.last_min_w = MIN_WINDOW_W;
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(MIN_WINDOW_W, 420.0)));
        }
    }
}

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

    /// Sidebar toggle: the first thing in the top strip, after the macOS window buttons.
    fn nav_controls(&mut self, ui: &mut egui::Ui, p: &theme::Palette, margin: f32) {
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
                        let r = r.tip(tip);
                        if r.clicked() {
                            ctx.send_viewport_cmd(cmd.unwrap());
                        }
                    }
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
            } else {
                // room for the system's close, minimise and zoom buttons, and a clear gap before the first icon
                ui.add_space(86.0 - margin);
            }
        }
        if self.settings_open {
            return;
        }
        if icons::button(ui, Icon::Sidebar, tr("Toggle sidebar (Cmd+B)"), self.sidebar_open, p).clicked() {
            self.toggle_sidebar();
        }
    }

    /// The window controls, the title, and right panel controls (no tabs: the whole bar drags the window).
    pub(super) fn topbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let p = theme::pal(ui);
        if self.state.tend_thread_tabs() {
            self.dirty = true;
        }
        let frame = egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8, 0));
        egui::Panel::top("topbar").exact_size(BAR_HEIGHT).frame(frame).show(ui, |ui| {
            window_grab(ui);
            let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                self.nav_controls(ui, &p, 8.0);
                ui.add_space(10.0);
                if self.settings_open {
                    ui.label(RichText::new(tr("Settings")).size(15.0).bold());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::button(ui, Icon::Close, tr("Done"), false, &p).clicked() {
                            self.settings_open = false;
                        }
                    });
                    return;
                }
                // on the right: the version and the side panel; the rest of the bar is free to drag the window by
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.state.code_mode {
                        // code mode: the open files have their tabs above the main window (`code_panel`), so this
                        // strip stays free to drag the window by
                        self.version_button(ui, &p);
                        return;
                    }
                    if selected.is_none() {
                        return;
                    }
                    let pane_shown = self.pane_open && !self.source_diff_visible();
                    if icons::button(ui, Icon::PaneRight, tr("Side panel: changes and terminal"), pane_shown, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    // the app's version (export and delete are in the right-click menu of a thread)
                    self.version_button(ui, &p);
                });
            });
        });
    }

    /// The app's version at the right end of the bar, in both modes. A click checks for a newer release;
    /// the answer is shown beside it for a few seconds. A release that was found stays beside the version
    /// as a download button, which opens its page.
    fn version_button(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        use crate::update::Status;
        let galley = ui.painter().layout_no_wrap(concat!("v", env!("CARGO_PKG_VERSION")).to_string(), egui::FontId::proportional(12.0), egui::Color32::PLACEHOLDER);
        let (rect, resp) = ui.allocate_exact_size(galley.size() + egui::vec2(12.0, 8.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Check for updates"));
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6.0, p.bubble);
        }
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, if resp.hovered() { p.text } else { p.weak });
        // a newer release was found (by the check every minute, or by a click): its download button sits
        // right beside the version
        let found = self.update.available.lock().unwrap().clone();
        if let Some(update) = found {
            update_button(ui, &update, p);
        }
        let status = self.update.status.lock().unwrap().clone();
        if resp.clicked() && !matches!(status, Status::Checking) {
            self.update.check();
            self.version_check = Some(None);
            ui.ctx().request_repaint();
        }
        let Some(arrived) = self.version_check else { return };
        // the answer stays a few seconds after it arrived
        let arrived = match (&status, arrived) {
            (Status::Checking | Status::Idle, _) => None,
            (_, None) => Some(Instant::now()),
            (_, at) => at,
        };
        if arrived.is_some_and(|at| at.elapsed() > Duration::from_secs(4)) {
            self.version_check = None;
            return;
        }
        self.version_check = Some(arrived);
        if let Some(at) = arrived {
            ui.ctx().request_repaint_after(Duration::from_secs(4).saturating_sub(at.elapsed()) + Duration::from_millis(50));
        }
        match &status {
            Status::Idle | Status::Checking => {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(RichText::new(tr("Checking for updates…")).size(12.0).color(p.weak));
            }
            Status::Current => {
                ui.label(RichText::new(tr("Up to date")).size(12.0).color(p.ok));
            }
            Status::Failed => {
                ui.label(RichText::new(tr("Check failed")).size(12.0).color(p.bad));
            }
            Status::Available(u) => {
                let link = ui.add(egui::Label::new(RichText::new(format!("{} v{}", tr("New version"), u.version)).size(12.0).color(p.accent)).sense(egui::Sense::click()));
                if link.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    crate::code::open_external(std::path::Path::new(&u.url), false);
                }
            }
        }
    }

    /// Window rules: the conversation keeps a minimum width; the side pane gives way (closes) when
    /// the window gets too narrow for it; opening it widens the window to the right when the screen
    /// has room, else it pushes the conversation over, and when even that is too tight the pane
    /// fills the window.
    pub(super) fn layout_rules(&mut self, ctx: &egui::Context) {
        if (MIN_WINDOW_W - self.last_min_w).abs() > 0.5 {
            self.last_min_w = MIN_WINDOW_W;
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(MIN_WINDOW_W, 420.0)));
        }
        if self.settings_open {
            return;
        }
        let screen_w = ctx.content_rect().width();
        let available = screen_w - ACTIVITY_WIDTH;
        let chat = !self.state.code_mode && !self.source_diff_visible();
        let pane_max = chat && self.pane_max;
        let sidebar_width = if self.state.code_mode { self.code_w } else { self.side_w };
        let side = if self.sidebar_open { sidebar_width } else { 0.0 };
        if self.pane_open != self.prev_pane_open {
            self.prev_pane_open = self.pane_open;
            if self.pane_open && chat && !pane_max && available - side < CENTER_MIN + self.pane_w {
                self.pane_max = true;
            }
        }
        let t = if pane_max || !chat { self.pane_open as u8 as f32 } else { ctx.animate_bool_with_time(egui::Id::unique("pane_t"), self.pane_open, 0.2) };
        self.pane_t = t;
        if t > 0.0 && t < 1.0 {
            ctx.request_repaint();
        }
        let narrowing = screen_w < self.last_screen_w - 0.5;
        let widening = screen_w > self.last_screen_w + 0.5;
        self.last_screen_w = screen_w;
        let pane_shown = chat && self.pane_open && self.state.selected.is_some() && !pane_max;
        let mut right = if pane_shown { self.pane_w } else { 0.0 };
        if pane_shown
            && (available - side < CENTER_MIN + PANE_MIN - 2.0
                || (narrowing && t >= 1.0 && available - side - right < CENTER_MIN - 2.0))
        {
            self.pane_open = false;
            self.prev_pane_open = false;
            self.pane_t = 0.0;
            right = 0.0;
        }
        if narrowing && !pane_max && self.sidebar_open && available - side - right < CENTER_MIN - 2.0 {
            self.sidebar_open = false;
            self.side_auto_folded = true;
        }
        if widening && self.side_auto_folded && !pane_max && available - sidebar_width - right >= CENTER_MIN + 20.0 {
            self.show_sidebar();
        }
    }
}

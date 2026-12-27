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

    /// The window controls, title or editor tabs, and right panel controls.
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
                // on the right: the version and the side panel; the tabs take what is left
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.state.code_mode {
                        // code mode: the open files are the tabs in this strip (the conversations have theirs in the chat view)
                        self.version_button(ui, &p);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| self.code.tab_strip(ui, &p));
                        return;
                    }
                    if selected.is_none() {
                        return;
                    }
                    let pane_shown = self.pane_open && !self.source_diff_visible();
                    if icons::button(ui, Icon::PaneRight, tr("Side panel: changes and terminal"), pane_shown, &p).clicked() {
                        actions.push(Action::TogglePane);
                    }
                    // the app's version (export and delete are in the right-click menu of a thread and of its tab)
                    self.version_button(ui, &p);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        // as tall as the buttons, so the tabs share one centre line with them
                        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            self.thread_tab_strip(ui, &p, actions);
                        });
                    });
                });
            });
        });
    }

    /// The chat view's strip of tabs, one for each thread opened (see `State::thread_tabs`): a click shows the
    /// thread, the cross (or a middle click) takes the tab away and leaves the thread. The thread of the
    /// start page, which has no tab yet, is shown as one that cannot be closed.
    pub(super) fn thread_tab_strip(&self, ui: &mut egui::Ui, p: &theme::Palette, actions: &mut Vec<Action>) {
        let selected = self.state.selected.as_deref();
        let mut shown: Vec<(&crate::model::Thread, bool)> = self.state.thread_tabs.iter().filter_map(|id| self.state.thread(id)).filter(|t| self.state.visible_thread(t)).map(|t| (t, true)).collect();
        if let Some(t) = selected.and_then(|id| self.state.thread(id)).filter(|t| t.start) {
            shown.push((t, false));
        }
        // the scroll state of the last frame: (offset, furthest offset), and a scroll the buttons asked for
        let state_id = egui::Id::NULL.with("thread_tabs_scroll_state");
        let pending_id = egui::Id::NULL.with("thread_tabs_scroll_to");
        let seen_id = egui::Id::NULL.with("thread_tabs_seen_selected");
        let (offset, max_offset) = ui.ctx().data(|d| d.get_temp::<(f32, f32)>(state_id)).unwrap_or((0.0, 0.0));
        let can_left = offset > 1.0;
        let can_right = offset < max_offset - 1.0;
        let seen = ui.ctx().data(|d| d.get_temp::<Option<String>>(seen_id)).flatten();
        let reveal = seen.as_deref() != selected;
        ui.ctx().data_mut(|d| d.insert_temp(seen_id, selected.map(str::to_string)));
        let step = 240.0;
        let mut jump: Option<f32> = None;
        let strip = |ui: &mut egui::Ui, jump: &mut Option<f32>| {
            // right button at the right edge, left button at the left edge of the strip: lit when there is more to scroll to
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if scroll_button(ui, Icon::ChevronRight, tr("Scroll tabs right"), can_right, p) {
                    *jump = Some((offset + step).min(max_offset));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if scroll_button(ui, Icon::ChevronLeft, tr("Scroll tabs left"), can_left, p) {
                        *jump = Some((offset - step).max(0.0));
                    }
                    self.thread_tab_scroll(ui, p, actions, shown, selected, reveal, state_id, pending_id);
                });
            });
        };
        strip(ui, &mut jump);
        if let Some(to) = jump {
            ui.ctx().data_mut(|d| d.insert_temp(pending_id, to));
            ui.ctx().request_repaint();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn thread_tab_scroll(&self, ui: &mut egui::Ui, p: &theme::Palette, actions: &mut Vec<Action>, shown: Vec<(&crate::model::Thread, bool)>, selected: Option<&str>, reveal: bool, state_id: egui::Id, pending_id: egui::Id) {
        let font = egui::TextStyle::Body.resolve(ui.style());
        // This layout contains only the tabs. Accept a vertical wheel as well as horizontal gestures.
        ui.style_mut().always_scroll_the_only_direction = true;
        let mut area = egui::ScrollArea::horizontal().id_salt("thread_tabs").max_width(ui.available_width()).auto_shrink([true, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        if let Some(to) = ui.ctx().data_mut(|d| d.remove_temp::<f32>(pending_id)) {
            area = area.horizontal_scroll_offset(to);
        }
        let out = area.show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (t, closable) in shown {
                    let on = selected == Some(t.id.as_str());
                    let title = if t.title.is_empty() { tr("New thread").to_string() } else { t.title.clone() };
                    let mut job = egui::text::LayoutJob::simple_singleline(title.clone(), font.clone(), if on { p.text } else { p.weak });
                    job.wrap = egui::text::TextWrapping { max_width: 170.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                    let galley = ui.painter().layout_job(job);
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 66.0, theme::TOP_TAB_HEIGHT), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).tip(title);
                    resp.context_menu(|ui| {
                        theme::menu_look(ui);
                        if closable && ui.button(tr("Close tab")).clicked() {
                            actions.push(Action::CloseThreadTab(t.id.clone()));
                            ui.close();
                        }
                        if ui.button(tr("Export conversation")).clicked() {
                            ui.ctx().copy_text(thread_markdown(t));
                            ui.close();
                        }
                        if t.remote.as_ref().is_some_and(|r| r.view.can_edit) && ui.button(tr("Rename")).clicked() {
                            actions.push(Action::RenameRemoteThread(t.id.clone()));
                            ui.close();
                        }
                        if t.remote.as_ref().is_none_or(|r| r.view.can_edit) && ui.button(tr("Delete thread")).clicked() {
                            actions.push(Action::DeleteThread(t.id.clone()));
                            ui.close();
                        }
                    });
                    if on {
                        ui.painter().rect(rect, 8.0, p.card, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 8.0, p.bubble);
                    }
                    // the mark of the agent the thread talks to, then its title
                    let brand = super::sidebar::thread_brand(&self.state, t).unwrap_or(icons::Brand::Other);
                    icons::paint_brand(ui.painter(), brand, egui::pos2(rect.left() + 17.0, rect.center().y), 14.0, p.weak);
                    // the glyphs centred, without the font's extra line spacing
                    let text_center = if galley.mesh_bounds.is_positive() { galley.mesh_bounds.center().y } else { galley.rect.center().y };
                    ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - text_center), galley, p.text);
                    let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 16.0, rect.center().y), egui::vec2(18.0, 18.0));
                    let cross = closable.then(|| ui.interact(x, resp.id.with("x"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand));
                    let (cross_hovered, cross_clicked) = cross.as_ref().map_or((false, false), |c| (c.hovered(), c.clicked()));
                    if cross_hovered {
                        ui.painter().rect_filled(x, 5.0, p.line);
                    }
                    if closable && (on || resp.hovered() || cross_hovered) {
                        icons::paint(ui.painter(), Icon::Close, egui::Rect::from_center_size(x.center(), egui::vec2(11.0, 11.0)), p.weak);
                    } else if t.busy || t.connecting {
                        // the thread works behind its tab
                        ui.painter().circle_filled(x.center(), 3.5, p.accent);
                    }
                    if closable && (cross_clicked || resp.middle_clicked()) {
                        actions.push(Action::CloseThreadTab(t.id.clone()));
                    } else if resp.clicked() && !on {
                        actions.push(Action::Select(t.id.clone()));
                    }
                    // a tab that just became the selected one is brought into view
                    if on && reveal {
                        ui.scroll_to_rect(rect, None);
                    }
                }
            });
        });
        let max = (out.content_size.x - out.inner_rect.width()).max(0.0);
        ui.ctx().data_mut(|d| d.insert_temp(state_id, (out.state.clamped_offset().x, max)));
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

/// A scroll arrow of the tab strip: lit and clickable when the tabs can go that way, else dimmed.
fn scroll_button(ui: &mut egui::Ui, icon: Icon, tip: &str, lit: bool, p: &theme::Palette) -> bool {
    if lit {
        icons::button(ui, icon, tip, false, p).clicked()
    } else {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
        icons::paint(ui.painter(), icon, rect, p.weak.gamma_multiply(0.4));
        false
    }
}

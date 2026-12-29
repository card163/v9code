//! The V9 platform account in the window: the account button above the settings gear (the user's
//! picture, or the default head-and-shoulders icon, with a dot while nobody is signed in) and the
//! Account page of the settings.

use super::*;
use crate::account::{Busy, Face, Provider};

/// The picture on the rail, in points.
const BUTTON_PICTURE: f32 = 24.0;
/// The picture on the Account page, in points.
const PAGE_PICTURE: f32 = 64.0;
const ERROR_RED: egui::Color32 = egui::Color32::from_rgb(214, 96, 96);
const ONLINE_GREEN: egui::Color32 = egui::Color32::from_rgb(52, 168, 83);
const ACCOUNT_PAGE: &str = "Account";
const GITHUB_MARK: &[u8] = include_bytes!("../../assets/brands/github.png");
const GOOGLE_MARK: &[u8] = include_bytes!("../../assets/brands/google.png");
/// The width of the buttons that carry a brand mark, in points.
const BRAND_BUTTON_W: f32 = 240.0;

/// What the sign-in page holds: the provider's page of a running browser sign-in (kept so it can be opened again
/// if the browser lost it), and what is typed for the phone sign-in.
#[derive(Default)]
pub(super) struct LoginPage {
    page: Option<String>,
    pub(super) phone: String,
    pub(super) code: String,
    awaiting_sms: bool,
    focus_code: bool,
    /// The profile shows the form for binding a number.
    pub(super) binding: bool,
    /// The marks of GitHub and Google, made when first drawn.
    brands: [Option<egui::TextureHandle>; 2],
    /// The platform was busy with the number on the previous frame.
    saving: bool,
    /// Somebody was signed in on the previous frame.
    was_signed_in: bool,
}

/// The texture of the user's picture and the version of the picture it was made from.
pub(super) type AvatarTexture = Option<(u64, egui::TextureHandle)>;

impl App {
    /// Every frame: takes in what the account threads reported, opens the provider's page in the
    /// browser when one is asked for, and keeps the picture's texture current.
    pub(super) fn tend_account(&mut self, ctx: &egui::Context) {
        self.account.poll();
        self.sync_presets();
        self.enforce_choice_limits();
        let events = self.account.take_team_events();
        self.teams.sync(ctx, self.account.session(), !events.is_empty());
        for post in self.teams.take_fresh_comments() {
            self.assist_issue(post);
        }
        for body in events.into_iter().filter(|body| !body.is_empty()) {
            self.alert(ctx, alerts::Kind::TeamNews, None, "团队动态".into(), body, None);
        }
        if let Some(url) = self.account.take_open_url() {
            ctx.open_url(egui::OpenUrl::new_tab(url.clone()));
            self.login.page = Some(url);
        }
        if !matches!(self.account.busy(), Busy::Browser(_) | Busy::Bind(_)) {
            self.login.page = None;
        }
        // a code that signed the user in is spent; clearing it on every frame would also empty the box of the form that
        // binds a number to a signed-in account
        let signed_in = self.account.is_signed_in();
        if signed_in && !self.login.was_signed_in {
            self.login.awaiting_sms = false;
            self.login.code.clear();
        }
        self.login.was_signed_in = signed_in;
        match self.account.avatar() {
            Some((version, avatar)) => {
                if self.avatar_tex.as_ref().map(|t| t.0) != Some(version) {
                    let image = egui::ColorImage::from_rgba_unmultiplied(avatar.size, &avatar.rgba);
                    let texture = ctx.load_texture("account_avatar", image, egui::TextureOptions::LINEAR);
                    self.avatar_tex = Some((version, texture));
                }
            }
            None => self.avatar_tex = None,
        }
    }

    /// Whether the settings are open on the Account page.
    pub(super) fn account_page_open(&self) -> bool {
        self.settings_open && SETTINGS_PAGES[self.settings_page.min(SETTINGS_PAGES.len() - 1)].title == ACCOUNT_PAGE
    }

    /// The account button above the gear: the user's picture, or the default icon when nobody is
    /// signed in or there is no picture. Nobody signed in: a dot, and a tip to sign in.
    pub(super) fn account_button(&mut self, ui: &mut egui::Ui, p: &theme::Palette) -> egui::Response {
        let selected = self.account_page_open();
        let name = self.account.user().map(|u| u.display_name.clone()).unwrap_or_default();
        match (self.account.face(), &self.avatar_tex) {
            (Face::Avatar, Some((_, texture))) => picture_button(ui, texture, &name, selected, p),
            (Face::SignIn, _) => {
                let button = icons::activity_button(ui, Icon::User, tr("Sign in to V9 Platform"), selected, p);
                paint_prompt_dot(ui, button.rect, p);
                button
            }
            _ => icons::activity_button(ui, Icon::User, &name, selected, p),
        }
    }

    /// The Account page: who is signed in, or the ways to sign in.
    pub(super) fn settings_account(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        if self.account.is_signed_in() {
            self.account_profile(ui, p);
        } else {
            self.account_sign_in(ui, p, false);
        }
    }

    fn account_profile(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let (name, email, providers, phone) = match self.account.user() {
            Some(u) => (u.display_name.clone(), u.email.clone().unwrap_or_default(), u.providers.clone(), u.phone.clone()),
            None => return,
        };
        // the name being edited lives here between frames
        let edit_id = egui::Id::NULL.with("account_name_edit");
        let mut editing: Option<String> = ui.data(|d| d.get_temp(edit_id));
        let (mut save, mut cancel, mut start, mut pick) = (false, false, false, false);
        let busy = self.account.is_updating_phone();
        let resettable = self.account.user().is_some_and(|u| u.avatar_resettable);
        let mut restore = false;
        row_frame(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                // the text block's height is known after it is laid out; keep it for the next frame so
                // the picture and the text both sit in the middle of the taller of the two
                let height_id = egui::Id::NULL.with("account_profile_text_height");
                let text_height: f32 = ui.data(|d| d.get_temp(height_id)).unwrap_or(PAGE_PICTURE);
                let row_height = text_height.max(PAGE_PICTURE);
                let (slot, _) = ui.allocate_exact_size(egui::vec2(PAGE_PICTURE, row_height), egui::Sense::hover());
                let rect = egui::Rect::from_center_size(slot.center(), egui::vec2(PAGE_PICTURE, PAGE_PICTURE));
                match &self.avatar_tex {
                    Some((_, texture)) => paint_picture(ui, texture, rect, PAGE_PICTURE / 2.0),
                    None => {
                        ui.painter().circle_filled(rect.center(), PAGE_PICTURE / 2.0, p.bubble);
                        icons::paint_scaled(ui.painter(), Icon::User, rect.center(), p.weak, 2.4);
                    }
                }
                let face = ui.interact(rect, egui::Id::NULL.with("account_picture_click"), egui::Sense::click());
                let face = face.on_hover_cursor(if busy { egui::CursorIcon::Default } else { egui::CursorIcon::PointingHand });
                // under the pointer: a dark band across the lower part of the picture, with a pencil
                if face.hovered() && !busy {
                    let band = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.top() + rect.height() * 0.66), rect.right_bottom());
                    let painter = ui.painter().with_clip_rect(band);
                    painter.circle_filled(rect.center(), PAGE_PICTURE / 2.0, egui::Color32::from_black_alpha(125));
                    icons::paint_scaled(ui.painter(), Icon::Edit, egui::pos2(rect.center().x, band.center().y), egui::Color32::WHITE, 1.0);
                }
                if face.tip(tr("Change picture")).clicked() && !busy {
                    pick = true;
                }
                let pad = (row_height - text_height) / 2.0;
                let block = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add_space(pad);
                    if let Some(draft) = editing.as_mut() {
                        ui.horizontal(|ui| {
                            let r = theme::input(ui, egui::TextEdit::singleline(draft).char_limit(crate::account::USER_NAME_MAX).desired_width(FIELD_W).margin(Margin::symmetric(8, 6)));
                            if !r.has_focus() && !ui.data(|d| d.get_temp::<bool>(edit_id.with("focused")).unwrap_or(false)) {
                                r.request_focus();
                                ui.data_mut(|d| d.insert_temp(edit_id.with("focused"), true));
                            }
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (widgets::dialog_button(ui, tr("Save"), !draft.trim().is_empty() && !busy).clicked() || enter) && !draft.trim().is_empty() {
                                save = true;
                            }
                            if widgets::dialog_button(ui, tr("Cancel"), true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                cancel = true;
                            }
                        });
                    } else {
                        // the name is the way in: a click turns it into a field
                        let label = ui.add(egui::Label::new(RichText::new(&name).size(18.0).bold()).sense(egui::Sense::click()));
                        let label = label.on_hover_cursor(if busy { egui::CursorIcon::Default } else { egui::CursorIcon::Text }).tip(tr("Click to edit the name"));
                        if label.hovered() && !busy {
                            let r = label.rect;
                            ui.painter().hline(r.x_range(), r.bottom() + 1.0, egui::Stroke::new(1.0, p.weak));
                        }
                        if label.clicked() && !busy {
                            start = true;
                        }
                    }
                    if !email.is_empty() {
                        ui.label(RichText::new(&email).color(p.weak));
                    }
                    if let Some(phone) = &phone {
                        ui.label(RichText::new(trf("Phone: {}", &[phone])).color(p.weak));
                    }
                    if !providers.is_empty() {
                        let names: Vec<&str> = providers.iter().map(|id| provider_name(id)).collect();
                        ui.label(RichText::new(trf("Linked: {}", &[&names.join(", ")])).color(p.weak));
                    }
                    // the way back to the picture the account came with, only when there is one
                    if resettable && editing.is_none() && widgets::dialog_button(ui, tr("Restore original picture"), !busy).clicked() {
                        restore = true;
                    }
                });
                let measured = block.response.rect.height() - pad;
                if (measured - text_height).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(height_id, measured));
                    ui.ctx().request_repaint();
                }
            });
        });
        if start {
            editing = Some(name.clone());
            ui.data_mut(|d| d.remove::<bool>(edit_id.with("focused")));
        }
        if save {
            if let Some(draft) = editing.take() {
                self.account.set_display_name(&draft);
            }
        }
        if cancel {
            editing = None;
        }
        match editing {
            Some(draft) => ui.data_mut(|d| {
                d.insert_temp(edit_id, draft);
            }),
            None => ui.data_mut(|d| {
                d.remove::<String>(edit_id);
            }),
        }
        if restore {
            self.account.reset_avatar();
        }
        if pick {
            if let Some(file) = rfd::FileDialog::new().set_title(tr("Choose a picture")).add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"]).pick_file() {
                self.account.set_avatar_file(file);
            }
        }
        self.account_security(ui, p);
        setting_row(ui, p, tr("Device icon"), "", |ui| {
            if let Some(icon) = device_icon::picker(ui, p, self.account.device_icon()) {
                self.account.set_device_icon(icon);
            }
        });
        let mut rename: Option<String> = None;
        setting_row(ui, p, tr("This computer"), tr("How this computer is listed among your devices. Up to 15 characters."), |ui| {
            let id = egui::Id::NULL.with("device_name_draft");
            let mut draft: String = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| self.account.device_name().to_string());
            let r = theme::input(ui, egui::TextEdit::singleline(&mut draft).char_limit(crate::account::DEVICE_NAME_MAX).desired_width(FIELD_W).margin(Margin::symmetric(8, 6)));
            if r.lost_focus() {
                // Enter or a click elsewhere keeps it; an empty box goes back to the machine's name
                rename = Some(draft.clone());
                ui.data_mut(|d| d.remove::<String>(id));
            } else if r.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, draft));
            } else {
                ui.data_mut(|d| d.remove::<String>(id));
            }
        });
        if let Some(name) = rename {
            self.account.set_device_name(&name);
        }
        setting_row(ui, p, tr("Platform"), "", |ui| {
            // right to left: the state, then the address
            let (state, color) = if self.account.is_online() { (tr("Connected"), ONLINE_GREEN) } else { (tr("Reconnecting…"), p.weak) };
            ui.label(RichText::new(state).color(color));
            ui.label(RichText::new(self.account.platform()).color(p.weak));
        });
        self.account_devices(ui, p);
        setting_row(ui, p, tr("Sign out"), tr("Removes the sign-in from this computer."), |ui| {
            if widgets::dialog_button(ui, tr("Sign out"), true).clicked() {
                self.account.sign_out();
            }
        });
        self.account_error(ui);
    }

    /// The user's devices on the platform, and which are online; the others can be controlled from here.
    fn account_devices(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.add_space(20.0);
        ui.label(RichText::new(tr("Devices")).size(16.0).bold());
        ui.add_space(6.0);
        let devices = self.account.devices().to_vec();
        if devices.is_empty() {
            ui.label(RichText::new(tr("Waiting for the platform…")).color(p.weak));
            return;
        }
        let sessions: Vec<_> = self.remote.viewers().into_iter().map(|i| i.device).collect();
        let mut control = None;
        for device in &devices {
            let this = device.id == self.account.device_id();
            // this computer's own state is what this window knows; the list may be a moment old
            let online = if this { self.account.is_online() } else { device.online };
            let title = if this { format!("{} ({})", device.name, tr("This computer")) } else { device.name.clone() };
            let detail = [device.platform.as_str(), device.app_version.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
            let can_control = !this && online && device.kind == "client" && device.allow_remote && !sessions.contains(&device.id);
            setting_row(ui, p, &title, &detail, |ui| {
                // right to left: the state, then what can be done
                let (state, color) = if online { (tr("Online"), ONLINE_GREEN) } else { (tr("Offline"), p.weak) };
                ui.label(RichText::new(state).color(color));
                if !device.device_icon.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(26., 26.), egui::Sense::hover());
                    device_icon::paint(ui, &device.device_icon, &device.platform, rect, p.text);
                }
                if can_control && widgets::dialog_button(ui, tr("Control"), true).clicked() {
                    control = Some(device.clone());
                }
            });
        }
        if let Some(device) = control {
            self.start_control(&device);
        }
        if let Some(error) = self.remote_ui.error.clone() {
            ui.add_space(8.0);
            ui.label(RichText::new(error).color(ERROR_RED));
        }
    }

    fn account_sign_in(&mut self, ui: &mut egui::Ui, p: &theme::Palette, gate: bool) {
        if !gate {
            ui.label(RichText::new(tr("Sign in to list this computer among your devices, and to see and control your other computers from here.")).color(p.weak));
            ui.add_space(16.0);
        }
        match self.account.busy() {
            Busy::Browser(provider) | Busy::Bind(provider) => self.account_waiting(ui, p, provider, false),
            Busy::Phone => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label(tr("Signing in…"));
                });
            }
            Busy::Idle if gate => self.gate_choices(ui, p),
            Busy::Idle => {
                self.phone_form(ui, p);
                ui.add_space(18.0);
                ui.label(RichText::new(tr("Or continue with")).small().color(p.weak));
                ui.add_space(6.0);
                for provider in [Provider::GitHub, Provider::Google] {
                    let label = trf("Continue with {}", &[provider_label(provider)]);
                    if self.brand_button(ui, p, provider, &label).clicked() {
                        self.account.sign_in_browser(provider);
                    }
                    ui.add_space(8.0);
                }
                ui.label(RichText::new(tr("A new account is made the first time you sign in.")).small().color(p.weak));
            }
        }
        self.account_error(ui);
    }

    /// What the window is while nobody is signed in: the sign-in, in the middle, and nothing else. The bar on
    /// top only moves the window (and, on Windows, holds its buttons).
    pub(super) fn login_gate(&mut self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        egui::Panel::top("gate_bar").exact_size(BAR_HEIGHT).frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8, 0))).show(ui, |ui| {
            window_grab(ui);
            if cfg!(windows) {
                ui.horizontal_centered(|ui| window_caption(ui, 8.0));
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.bg)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let width = ui.available_width().min(352.0) - 32.0;
                let id = ui.scope_id().with("login_height");
                let height = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(308.0);
                let top = (ui.ctx().content_rect().center().y - ui.cursor().top() - height / 2.0).max(12.0);
                ui.add_space(top);
                let left = ui.ctx().content_rect().center().x - width / 2.0;
                let rect = egui::Rect::from_min_size(egui::pos2(left, ui.cursor().top()), egui::vec2(width.max(1.0), ui.available_height()));
                let form = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    if self.login.awaiting_sms {
                        if let Some((_, seconds)) = self.account.code_wait().filter(|(phone, _)| *phone == self.login.phone) {
                            self.gate_sms(ui, &p, seconds);
                            self.account_error(ui);
                            return;
                        }
                    }
                    let (title, _) = ui.allocate_exact_size(egui::vec2(width, 36.0), egui::Sense::hover());
                    ui.painter().text(title.center(), egui::Align2::CENTER_CENTER, tr("Sign in or register"), style::bold_font(28.0), p.text);
                    ui.add_space(24.0);
                    self.account_sign_in(ui, &p, true);
                });
                let measured = form.response.rect.height();
                if (measured - height).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(id, measured));
                    ui.ctx().request_discard("center login form");
                }
                ui.add_space(12.0);
            });
        });
    }

    fn gate_choices(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        for provider in [Provider::Google, Provider::GitHub] {
            let label = trf("Continue with {}", &[provider_label(provider)]);
            let (texture, tint) = self.brand_mark(ui.ctx(), p, provider);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 42.0), egui::Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            ui.painter().rect(rect, 21.0, if response.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
            let text = ui.painter().layout_no_wrap(label, egui::FontId::proportional(14.0), p.text);
            let x = rect.center().x - (text.size().x + 26.0) / 2.0;
            let mark = egui::Rect::from_min_size(egui::pos2(x, rect.center().y - 9.0), egui::vec2(18.0, 18.0));
            egui::Image::new((texture, mark.size())).tint(tint).paint_at(ui, mark);
            ui.painter().galley(egui::pos2(x + 26.0, rect.center().y - text.size().y / 2.0), text, p.text);
            if response.clicked() {
                self.account.sign_in_browser(provider);
            }
            ui.add_space(10.0);
        }
        let (row, _) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::hover());
        let label = ui.painter().text(row.center(), egui::Align2::CENTER_CENTER, tr("Or"), egui::FontId::proportional(13.0), p.weak);
        ui.painter().hline(row.left()..=label.left() - 12.0, row.center().y, egui::Stroke::new(1.0, p.line));
        ui.painter().hline(label.right() + 12.0..=row.right(), row.center().y, egui::Stroke::new(1.0, p.line));
        ui.add_space(10.0);
        let field = Self::gate_field(ui, p, &mut self.login.phone, tr("11-digit mobile number"));
        clean_phone(&mut self.login.phone);
        if field.changed() {
            self.login.awaiting_sms = false;
            self.login.code.clear();
        }
        if self.gate_continue(ui, p, &field) {
            if self.login.phone.len() != PHONE_DIGITS {
                field.request_focus();
                return;
            }
            self.login.awaiting_sms = true;
            self.login.focus_code = true;
            if !self.account.code_wait().is_some_and(|(phone, seconds)| phone == self.login.phone && seconds > 0) {
                self.account.send_phone_code(&self.login.phone);
            }
        }
    }

    fn gate_field(ui: &mut egui::Ui, p: &theme::Palette, value: &mut String, hint: &str) -> egui::Response {
        let width = ui.available_width();
        ui.add(egui::TextEdit::singleline(value).id_salt(hint)
            .hint_text(hint).font(egui::FontId::proportional(14.0))
            .min_size(egui::vec2(width, 46.0))
            .align(egui::Align2::LEFT_CENTER)
            .frame(egui::Frame::new().inner_margin(Margin::symmetric(18, 0)).fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(23.0)))
    }

    fn gate_continue(&self, ui: &mut egui::Ui, p: &theme::Palette, field: &egui::Response) -> bool {
        ui.add_space(16.0);
        let enabled = !self.account.is_sending_code() && matches!(self.account.busy(), Busy::Idle);
        let button = egui::Button::new(RichText::new(tr("Continue")).size(14.0).bold().color(p.bg))
            .fill(p.text).corner_radius(21.0);
        let clicked = ui.add_enabled_ui(enabled, |ui| {
            ui.add_sized([ui.available_width(), 42.0], button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
        }).inner;
        enabled && (clicked || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))))
    }

    fn gate_sms(&mut self, ui: &mut egui::Ui, p: &theme::Palette, seconds: u64) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let (title, _) = ui.allocate_exact_size(egui::vec2(width, 36.0), egui::Sense::hover());
        ui.painter().text(title.center(), egui::Align2::CENTER_CENTER, tr("Check your phone"), style::bold_font(28.0), p.text);
        ui.add_space(18.0);
        let phone = &self.login.phone;
        let masked = format!("{}****{}", &phone[..3], &phone[7..]);
        let message = trf("Enter the code we just sent to {}", &[&masked]);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(message).size(15.0).color(p.weak));
        });
        ui.add_space(26.0);
        let previous = self.login.code.clone();
        let field = Self::gate_field(ui, p, &mut self.login.code, tr("Verification code"));
        if std::mem::take(&mut self.login.focus_code) {
            field.request_focus();
        }
        let completed = sms_code_completed(&previous, &mut self.login.code);
        let manual = self.gate_continue(ui, p, &field);
        let can_submit = !self.account.is_sending_code() && matches!(self.account.busy(), Busy::Idle);
        if manual || (completed && can_submit) {
            if self.login.code.len() == CODE_DIGITS {
                self.account.sign_in_phone(&self.login.phone, &self.login.code);
            } else {
                field.request_focus();
            }
        }
        ui.add_space(12.0);
        let idle = !self.account.is_sending_code() && matches!(self.account.busy(), Busy::Idle);
        let resend = if seconds > 0 {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            trf("Resend code ({})", &[&seconds.to_string()])
        } else {
            tr("Resend code").to_owned()
        };
        let link = |ui: &mut egui::Ui, label: &str, enabled: bool| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.add_sized([width, 34.0], egui::Button::new(RichText::new(label).size(14.0).color(p.text)).frame(false))
                    .on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
            }).inner
        };
        if link(ui, &resend, idle && seconds == 0) {
            self.login.focus_code = true;
            self.login.code.clear();
            self.account.send_phone_code(&self.login.phone);
        }
        ui.add_space(7.0);
        if link(ui, tr("Use another phone number"), idle) {
            self.login.awaiting_sms = false;
            self.login.phone.clear();
            self.login.code.clear();
            self.account.clear_sign_in_error();
        }
    }

    /// The mark of a provider, as a texture (made once) and the colour to draw it in: the mark of GitHub is a single
    /// colour that follows the theme, Google's keeps its own.
    fn brand_mark(&mut self, ctx: &egui::Context, p: &theme::Palette, provider: Provider) -> (egui::TextureId, egui::Color32) {
        let (slot, bytes, tint) = match provider {
            Provider::GitHub => (0, GITHUB_MARK, p.text),
            Provider::Google => (1, GOOGLE_MARK, egui::Color32::WHITE),
        };
        if self.login.brands[slot].is_none() {
            let image = image::load_from_memory(bytes).map(|i| i.to_rgba8()).ok();
            let color = match &image {
                Some(rgba) => egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()),
                None => egui::ColorImage::filled([1, 1], egui::Color32::TRANSPARENT),
            };
            self.login.brands[slot] = Some(ctx.load_texture(format!("brand-{}", provider.id()), color, egui::TextureOptions::LINEAR));
        }
        let texture = self.login.brands[slot].as_ref().map(|t| t.id()).unwrap_or_default();
        (texture, tint)
    }

    /// A button with the provider's mark in front of the text.
    fn brand_button(&mut self, ui: &mut egui::Ui, p: &theme::Palette, provider: Provider, label: &str) -> egui::Response {
        let (texture, tint) = self.brand_mark(ui.ctx(), p, provider);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(BRAND_BUTTON_W.min(ui.available_width()), 36.0), egui::Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect(rect, 8.0, if response.hovered() { p.bubble } else { p.card }, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
        let mark = egui::Rect::from_center_size(egui::pos2(rect.left() + 22.0, rect.center().y), egui::vec2(18.0, 18.0));
        egui::Image::new((texture, mark.size())).tint(tint).paint_at(ui, mark);
        ui.painter().text(egui::pos2(rect.left() + 42.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), p.text);
        response
    }

    /// Phone number and the button for the code on one line; the code and the button that uses it on the next.
    /// True when the user presses the button (`action`) or Enter with both filled in.
    fn phone_fields(&mut self, ui: &mut egui::Ui, p: &theme::Palette, action: &str) -> bool {
        let margin = Margin::symmetric(8, 6);
        let mut submit = false;
        ui.set_max_width(420.0);
        ui.label(RichText::new(tr("Phone number (mainland China)")).small().color(p.weak));
        ui.add_space(4.0);
        let wait = self.account.code_wait().filter(|(phone, _)| *phone == self.login.phone.trim()).map_or(0, |(_, seconds)| seconds);
        let digits = self.login.phone.chars().filter(char::is_ascii_digit).count();
        let can_ask = digits == PHONE_DIGITS && wait == 0 && !self.account.is_sending_code();
        ui.horizontal(|ui| {
            theme::input(ui, egui::TextEdit::singleline(&mut self.login.phone).hint_text(tr("11-digit mobile number")).desired_width(FIELD_W).margin(margin));
            clean_phone(&mut self.login.phone);
            let label = if wait > 0 { trf("Resend in {}s", &[&wait.to_string()]) } else { tr("Send code").to_string() };
            if ui.add_enabled(can_ask, egui::Button::new(label).min_size(egui::vec2(SEND_BUTTON_W, 30.0))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.account.send_phone_code(&self.login.phone);
            }
        });
        if wait > 0 {
            // the count goes down on its own
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Verification code")).small().color(p.weak));
        ui.add_space(4.0);
        let ready = digits == PHONE_DIGITS && self.login.code.chars().filter(char::is_ascii_digit).count() == CODE_DIGITS;
        ui.horizontal(|ui| {
            let r = theme::input(ui, egui::TextEdit::singleline(&mut self.login.code).hint_text(tr("6 digits")).char_limit(CODE_DIGITS).desired_width(FIELD_W).margin(margin));
            self.login.code.retain(|c| c.is_ascii_digit());
            submit = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if widgets::primary_button(ui, action, ready, p) {
                submit = true;
            }
        });
        submit && ready
    }

    /// Phone number, the code sent to it by SMS, and the sign-in.
    fn phone_form(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        if self.phone_fields(ui, p, tr("Sign in")) {
            self.account.sign_in_phone(&self.login.phone, &self.login.code);
        }
    }

    /// The ways to sign in to the account: the phone number, GitHub and Google, each with its mark, and how to add
    /// or remove it.
    fn account_security(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.add_space(20.0);
        ui.label(RichText::new(tr("Security")).size(16.0).bold());
        ui.add_space(6.0);
        if let Busy::Bind(provider) = self.account.busy() {
            self.account_waiting(ui, p, provider, true);
            return;
        }
        self.account_phone(ui, p);
        let providers = self.account.user().map(|u| u.providers.clone()).unwrap_or_default();
        let busy = self.account.is_updating_phone();
        for provider in [Provider::GitHub, Provider::Google] {
            let bound = providers.iter().any(|id| id == provider.id());
            let (texture, tint) = self.brand_mark(ui.ctx(), p, provider);
            let mut action = None;
            method_row(
                ui,
                p,
                |ui, rect| {
                    egui::Image::new((texture, rect.size())).tint(tint).paint_at(ui, rect);
                },
                provider_label(provider),
                if bound { tr("Bound") } else { tr("Not bound") },
                |ui| {
                    if bound {
                        if widgets::dialog_button(ui, tr("Unbind"), !busy).clicked() {
                            action = Some(false);
                        }
                    } else if widgets::dialog_button(ui, tr("Bind"), !busy).clicked() {
                        action = Some(true);
                    }
                },
            );
            match action {
                Some(true) => self.account.bind_provider(provider),
                Some(false) => self.account.remove_provider(provider),
                None => {}
            }
        }
    }

    /// The phone number of the signed-in account: what it is, and how to bind, change or remove it.
    fn account_phone(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let current = self.account.user().and_then(|u| u.phone.clone());
        if self.login.binding {
            row_frame(ui, p, |ui| {
                ui.label(RichText::new(if current.is_some() { tr("Change phone number") } else { tr("Bind phone number") }).size(14.0));
                ui.add_space(8.0);
                if self.account.is_updating_phone() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(tr("Saving…"));
                    });
                    return;
                }
                if self.phone_fields(ui, p, tr("Bind")) {
                    self.account.bind_phone(&self.login.phone, &self.login.code);
                }
                ui.add_space(8.0);
                if widgets::dialog_button(ui, tr("Cancel"), true).clicked() {
                    self.login.binding = false;
                }
            });
            // saving ended without a complaint: the number is bound, the form goes
            let saving = self.account.is_updating_phone();
            if self.login.saving && !saving && self.account.error().is_none() {
                self.login.binding = false;
            }
            self.login.saving = saving;
            return;
        }
        let busy = self.account.is_updating_phone();
        let mut action = None;
        method_row(
            ui,
            p,
            |ui, rect| icons::paint(ui.painter(), Icon::Phone, rect, p.text),
            tr("Phone number"),
            current.as_deref().unwrap_or(tr("Not bound")),
            |ui| {
                // right to left
                if current.is_some() && widgets::dialog_button(ui, tr("Remove"), !busy).clicked() {
                    action = Some(false);
                }
                if widgets::dialog_button(ui, if current.is_some() { tr("Change") } else { tr("Bind") }, !busy).clicked() {
                    action = Some(true);
                }
            },
        );
        match action {
            Some(true) => {
                self.login.binding = true;
                self.login.code.clear();
            }
            Some(false) => self.account.remove_phone(),
            None => {}
        }
    }

    fn account_waiting(&mut self, ui: &mut egui::Ui, p: &theme::Palette, provider: Provider, binding: bool) {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new());
            let text = if binding { trf("Finish binding {} in your browser…", &[provider_label(provider)]) } else { trf("Finish signing in with {} in your browser…", &[provider_label(provider)]) };
            ui.label(text);
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if let Some(page) = self.login.page.clone() {
                if widgets::dialog_button(ui, tr("Open the page again"), true).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(page));
                }
            }
            if widgets::dialog_button(ui, tr("Cancel"), true).clicked() {
                self.account.cancel();
            }
        });
        ui.add_space(6.0);
        ui.label(RichText::new(tr("This page updates by itself once you are done.")).small().color(p.weak));
    }

    fn account_error(&self, ui: &mut egui::Ui) {
        if let Some(error) = self.account.error() {
            ui.add_space(12.0);
            ui.label(RichText::new(error).color(ERROR_RED));
        }
    }
}

fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::GitHub => "GitHub",
        Provider::Google => "Google",
    }
}

fn provider_name(id: &str) -> &str {
    match id {
        "github" => "GitHub",
        "google" => "Google",
        other => other,
    }
}

/// A round picture in `rect`.
fn paint_picture(ui: &egui::Ui, texture: &egui::TextureHandle, rect: egui::Rect, radius: f32) {
    egui::Image::new((texture.id(), rect.size())).corner_radius(radius).paint_at(ui, rect);
}

/// The rail button when the user's picture is there: the picture in a ring that follows the state
/// of the other rail buttons (accent when selected, brighter under the pointer).
fn picture_button(ui: &mut egui::Ui, texture: &egui::TextureHandle, name: &str, selected: bool, p: &theme::Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).tip(name);
    let face = egui::Rect::from_center_size(rect.center(), egui::vec2(BUTTON_PICTURE, BUTTON_PICTURE));
    paint_picture(ui, texture, face, BUTTON_PICTURE / 2.0);
    let (ring, width) = if selected {
        (p.accent, 2.0)
    } else if response.hovered() {
        (p.text, 1.0)
    } else {
        (p.line, 1.0)
    };
    ui.painter().circle_stroke(face.center(), BUTTON_PICTURE / 2.0 + 0.5, egui::Stroke::new(width, ring));
    response
}

/// A dot on the corner of the account button: nobody is signed in.
fn paint_prompt_dot(ui: &egui::Ui, button: egui::Rect, p: &theme::Palette) {
    let centre = button.right_top() + egui::vec2(-5.5, 5.5);
    ui.painter().circle_filled(centre, 5.0, p.side);
    ui.painter().circle_filled(centre, 3.5, p.badge);
}

/// Digits in a mainland mobile number, and in a code.
const PHONE_DIGITS: usize = 11;
const CODE_DIGITS: usize = 6;
/// The width of the "Send code" button, in points.
const SEND_BUTTON_W: f32 = 112.0;
/// The width of the number and the code boxes: eleven digits and a little room.
const FIELD_W: f32 = 150.0;

/// Keeps what a person typed or pasted as a number: digits only, without a `86` country code, at most 11.
pub(super) fn clean_phone(phone: &mut String) {
    phone.retain(|c| c.is_ascii_digit());
    if phone.len() > PHONE_DIGITS && phone.starts_with("86") {
        phone.drain(..2);
    }
    phone.truncate(PHONE_DIGITS);
}

/// One way to sign in: its mark, name and state on the left, what can be done on the right.
fn method_row(ui: &mut egui::Ui, p: &theme::Palette, mark: impl FnOnce(&mut egui::Ui, egui::Rect), title: &str, status: &str, buttons: impl FnOnce(&mut egui::Ui)) {
    row_frame(ui, p, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            mark(ui, rect);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(14.0));
                ui.label(RichText::new(status).small().color(p.weak));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons);
        });
    });
}

// Compare the cleaned values so a repaint or an ignored keystroke cannot retry a failed login.
fn sms_code_completed(previous: &str, code: &mut String) -> bool {
    code.retain(|c| c.is_ascii_digit());
    code.truncate(CODE_DIGITS);
    code.len() == CODE_DIGITS && code != previous
}

#[test]
fn sms_code_completion_only_triggers_on_a_new_full_code() {
    assert!(!sms_code_completed("1234", &mut "12345".to_owned()));
    assert!(sms_code_completed("12345", &mut "123456".to_owned()));
    assert!(sms_code_completed("", &mut "123 456".to_owned()));
    assert!(!sms_code_completed("123456", &mut "123456".to_owned()));
    assert!(!sms_code_completed("123456", &mut "1234567".to_owned()));
    assert!(sms_code_completed("123456", &mut "123457".to_owned()));
}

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
            self.account_sign_in(ui, p);
        }
    }

    fn account_profile(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let (name, email, providers, phone) = match self.account.user() {
            Some(u) => (u.display_name.clone(), u.email.clone().unwrap_or_default(), u.providers.clone(), u.phone.clone()),
            None => return,
        };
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
                let pad = (row_height - text_height) / 2.0;
                let block = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add_space(pad);
                    ui.label(RichText::new(&name).size(18.0).bold());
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
                });
                let measured = block.response.rect.height() - pad;
                if (measured - text_height).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(height_id, measured));
                    ui.ctx().request_repaint();
                }
            });
        });
        self.account_security(ui, p);
        setting_row(ui, p, tr("This computer"), tr("How this computer is listed among your devices."), |ui| {
            ui.label(RichText::new(self.account.device_name()).color(p.weak));
        });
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

    fn account_sign_in(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        ui.label(RichText::new(tr("Sign in to list this computer among your devices, and to see and control your other computers from here.")).color(p.weak));
        ui.add_space(16.0);
        match self.account.busy() {
            Busy::Browser(provider) | Busy::Bind(provider) => self.account_waiting(ui, p, provider, false),
            Busy::Phone => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label(tr("Signing in…"));
                });
            }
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

//! Whether the system lets this app show notifications, and a strip that says so when it does not,
//! with a button to the place where the person can switch them on.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;

/// How often the answer is asked again (and always when the window comes back to the front: the person
/// may just have switched the notifications on in the settings of the system).
const RECHECK: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Access {
    /// Not asked yet, not known, or the system has no such switch.
    Unknown,
    Allowed,
    Denied,
}

impl Access {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Allowed,
            2 => Self::Denied,
            _ => Self::Unknown,
        }
    }
}

/// Everything the window keeps about it.
pub(super) struct Permission {
    answer: Arc<AtomicU8>,
    asked: Option<Instant>,
    was_focused: bool,
    /// The person closed the strip; it stays closed until the next start.
    closed: bool,
}

impl Default for Permission {
    fn default() -> Self {
        Self { answer: Arc::new(AtomicU8::new(0)), asked: None, was_focused: true, closed: false }
    }
}

impl Permission {
    pub(super) fn access(&self) -> Access {
        Access::from_u8(self.answer.load(Ordering::Relaxed))
    }

    /// Asks the system again when it is time (off the window's thread: the system may take a moment).
    fn tend(&mut self, ctx: &egui::Context, focused: bool) {
        let back = focused && !self.was_focused;
        self.was_focused = focused;
        if !back && self.asked.is_some_and(|at| at.elapsed() < RECHECK) {
            return;
        }
        self.asked = Some(Instant::now());
        let (answer, ctx) = (self.answer.clone(), ctx.clone());
        std::thread::spawn(move || {
            let now = check();
            let code = match now {
                Access::Unknown => 0,
                Access::Allowed => 1,
                Access::Denied => 2,
            };
            if answer.swap(code, Ordering::Relaxed) != code {
                ctx.request_repaint();
            }
        });
    }
}

impl App {
    /// A thin strip under the top bar while the system keeps this app's notifications off.
    pub(super) fn permission_strip(&mut self, ui: &mut egui::Ui) {
        let focused = ui.input(|i| i.focused);
        self.permission.tend(ui.ctx(), focused);
        if self.permission.closed || self.permission.access() != Access::Denied {
            return;
        }
        let p = theme::pal(ui);
        let frame = egui::Frame::new().fill(p.bubble).inner_margin(Margin::symmetric(12, 6));
        egui::Panel::top("notice_access").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(RichText::new(tr("Notifications are off for V9 Code, so new messages will not pop up. Turn them on in the system settings.")).small().color(p.text));
                if widgets::dialog_button(ui, tr("Open settings"), true).clicked() {
                    open_settings();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::circle_close(ui, &p).clicked() {
                        self.permission.closed = true;
                    }
                });
            });
        });
    }
}

/// Asks the system (blocks for a moment).
fn check() -> Access {
    #[cfg(target_os = "macos")]
    return mac_check();
    #[cfg(windows)]
    return windows_check();
    #[cfg(not(any(target_os = "macos", windows)))]
    Access::Unknown
}

/// Opens the page of the system where notifications are switched on or off.
fn open_settings() {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.Notifications-Settings.extension").spawn();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd").args(["/C", "start", "", "ms-settings:notifications"]).creation_flags(CREATE_NO_WINDOW).spawn();
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// macOS: `UNUserNotificationCenter` only answers for a signed app bundle; a bare binary (cargo run) has
/// no permission to speak of, and asking would raise an exception.
#[cfg(target_os = "macos")]
fn mac_check() -> Access {
    use block2::RcBlock;
    use objc2_user_notifications::{UNNotificationSettings, UNUserNotificationCenter};
    use std::ptr::NonNull;

    let in_bundle = std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/"));
    if !in_bundle {
        return Access::Unknown;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let handler = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // 0 not asked yet, 1 denied, 2 allowed, 3 provisional, 4 ephemeral
        let status = unsafe { settings.as_ref() }.authorizationStatus().0;
        let _ = tx.send(status);
    });
    UNUserNotificationCenter::currentNotificationCenter().getNotificationSettingsWithCompletionHandler(&handler);
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(1) => Access::Denied,
        Ok(2..=4) => Access::Allowed,
        _ => Access::Unknown,
    }
}

/// Windows: the switch for all notifications and the one of this app, both in the registry of the person.
#[cfg(windows)]
fn windows_check() -> Access {
    use std::os::windows::process::CommandExt;
    let off = |key: &str, name: &str| -> bool {
        std::process::Command::new("reg")
            .args(["query", key, "/v", name])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().last().is_some_and(|v| v == "0x0"))
            .unwrap_or(false)
    };
    let all = r"HKCU\Software\Microsoft\Windows\CurrentVersion\PushNotifications";
    let app = format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{}", alerts::APP_ID);
    if off(all, "ToastEnabled") || off(&app, "Enabled") {
        Access::Denied
    } else {
        Access::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_answer_reads_back() {
        assert_eq!(Access::from_u8(0), Access::Unknown);
        assert_eq!(Access::from_u8(1), Access::Allowed);
        assert_eq!(Access::from_u8(2), Access::Denied);
        assert_eq!(Access::from_u8(9), Access::Unknown);
    }

    #[test]
    fn nothing_is_claimed_before_the_system_has_answered() {
        assert_eq!(Permission::default().access(), Access::Unknown);
    }
}

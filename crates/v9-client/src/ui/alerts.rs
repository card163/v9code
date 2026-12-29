//! What reaches the user while they are somewhere else: a line in the bell list, a notification of the system
//! and, unless sounds are muted, a sound that tells the kinds apart (team messages, team news, bots).

use super::*;

/// How the picture of a notice face is made, when it is needed.
type FaceImage = Box<dyn FnOnce() -> Option<(Vec<u8>, [usize; 2])>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// A private message from a person of a team.
    Team,
    /// News of the teams: a request to join, a mention, an issue.
    TeamNews,
    /// A bot's conversation has something new.
    Bot,
}

impl Kind {
    /// The sound of the system for this kind of message.
    pub(super) fn sound(self) -> &'static str {
        #[cfg(target_os = "macos")]
        return match self {
            Kind::Team => "Glass",
            Kind::TeamNews => "Hero",
            Kind::Bot => "Pop",
        };
        #[cfg(target_os = "windows")]
        return match self {
            Kind::Team => "IM",
            Kind::TeamNews => "Reminder",
            Kind::Bot => "Mail",
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        return match self {
            Kind::Team => "message-new-instant",
            Kind::TeamNews => "dialog-information",
            Kind::Bot => "message",
        };
    }
}

/// Whose face a notification shows.
#[derive(Clone)]
pub(super) enum Face {
    /// One of the bot pictures (its number).
    Bot(u8),
    /// A person of a team, by the address of their picture (none: the notification has no picture of its own).
    Person(Option<String>),
}

/// The picture for a notification as a round PNG file (what the system shows), made once and kept in the
/// temporary folder. Fetches the picture of a person, so this is for a thread of its own, not the window.
pub(super) fn face_file(face: &Face) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let dir = std::env::temp_dir().join("v9-notice-faces");
    std::fs::create_dir_all(&dir).ok()?;
    let (name, rgba, size): (String, FaceImage, u32) = match face {
        Face::Bot(index) => {
            let index = (*index).min(19);
            (
                format!("bot-{index}.png"),
                Box::new(move || {
                    let atlas = attach::decode_bytes(include_bytes!("../../../../assets/bot-avatars.webp")).ok()?;
                    let [w, h] = atlas.size;
                    let (cw, ch) = (w / 5, h / 4);
                    let (cx, cy) = (usize::from(index % 5) * cw, usize::from(index / 5) * ch);
                    let mut cell = Vec::with_capacity(cw * ch * 4);
                    for y in cy..cy + ch {
                        for x in cx..cx + cw {
                            cell.extend_from_slice(&atlas.pixels[y * w + x].to_srgba_unmultiplied());
                        }
                    }
                    Some((cell, [cw, ch]))
                }),
                128,
            )
        }
        Face::Person(Some(url)) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            url.hash(&mut hasher);
            let url = url.clone();
            (
                format!("person-{:x}.png", hasher.finish()),
                Box::new(move || crate::account::teammate_picture(&url).map(|a| (a.rgba, a.size))),
                128,
            )
        }
        Face::Person(None) => return None,
    };
    let path = dir.join(name);
    if path.exists() {
        return Some(path);
    }
    let (pixels, [w, h]) = rgba()?;
    let image = image::RgbaImage::from_raw(w as u32, h as u32, pixels)?;
    // a circle: what lies outside it is clear
    let mut round = image::imageops::resize(&image, size, size, image::imageops::FilterType::Triangle);
    let r = size as f32 / 2.0;
    for (x, y, px) in round.enumerate_pixels_mut() {
        let d = ((x as f32 + 0.5 - r).powi(2) + (y as f32 + 0.5 - r).powi(2)).sqrt();
        let edge = (r - d).clamp(0.0, 1.0);
        px[3] = (f32::from(px[3]) * edge) as u8;
    }
    round.save_with_format(&path, image::ImageFormat::Png).ok()?;
    Some(path)
}

/// The identity of this app for the notifications of Windows (its name and its icon at the top of each).
#[cfg(windows)]
pub(super) const APP_ID: &str = "dev.v9code.client";

/// Tells Windows who `APP_ID` is, once: a program that was not installed as a "modern" app is only allowed to
/// notify under an identity that is registered for it (without one the toast is not shown at all).
#[cfg(windows)]
pub(super) fn register_app_id() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use std::os::windows::process::CommandExt;
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{APP_ID}");
        let set = |name: &str, value: &str| {
            let _ = std::process::Command::new("reg")
                .args(["add", &key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])
                .creation_flags(0x0800_0000) // no console window
                .output();
        };
        set("DisplayName", "V9 Code");
        if let Some(icon) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("v9.ico"))).filter(|p| p.exists()) {
            set("IconUri", &icon.to_string_lossy());
        }
    });
}

/// Why a notification of the system was not shown, in a file in the temporary folder (a program of the window
/// system has no console to say it to).
pub(super) fn log_failure(what: &str) {
    use std::io::Write;
    eprintln!("{what}");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("v9-notice.log")) {
        let _ = writeln!(file, "{} {what}", usage::now_secs());
    }
}

/// How a conversation with a person is named in a notice (a click on the notice opens it).
pub(super) fn peer_target(user: u64) -> String {
    format!("peer:{user}")
}

impl App {
    /// The sound for `kind`, unless sounds are muted.
    pub(super) fn sound_for(&self, kind: Kind) -> Option<&'static str> {
        (!self.state.mute_sounds).then(|| kind.sound())
    }

    /// Tells the user: a line in the bell list and a notification of the system (with the sound of `kind`).
    /// `target` is what a click opens: a thread's id, or [`peer_target`].
    pub(super) fn alert(&mut self, ctx: &egui::Context, kind: Kind, target: Option<String>, title: String, body: String, face: Option<Face>) {
        self.push_notice(target.as_deref(), Some(title.clone()), body.clone());
        // a notification about a person can be answered in the notification itself (where the system has that)
        let reply = kind == Kind::Team;
        self.desktop_alert(ctx, target.unwrap_or_default(), title, body, self.sound_for(kind), face, reply);
    }

    /// Whether the window is in front, so that what is shown in it is seen.
    pub(super) fn window_watched(ctx: &egui::Context) -> bool {
        ctx.input(|i| i.focused && i.viewport().minimized != Some(true))
    }

    /// Takes in what the people of the teams wrote while this device was not looking: one notice for each person.
    pub(super) fn tend_team_messages(&mut self, ctx: &egui::Context) {
        let mut per_person: Vec<(u64, usize, String)> = Vec::new();
        for (user, preview) in self.direct.take_alerts() {
            match per_person.iter_mut().find(|p| p.0 == user) {
                Some(p) => {
                    p.1 += 1;
                    p.2 = preview;
                }
                None => per_person.push((user, 1, preview)),
            }
        }
        // a bot that helps with the chat looks at what came in
        for (user, ..) in &per_person {
            self.assist_dm(*user);
        }
        for (user, count, preview) in per_person {
            // the conversation is open in the window in front: it is being read
            if Self::window_watched(ctx) && self.direct.peer == Some(user) {
                continue;
            }
            let contact = self.direct.contacts.iter().find(|c| c.id == user);
            let name = contact.map_or_else(|| "团队成员".to_string(), |c| c.name.clone());
            let face = Face::Person(contact.and_then(|c| c.picture.clone()));
            let body = if count > 1 { trf("{} new messages: {}", &[&count.to_string(), &preview]) } else { preview };
            self.alert(ctx, Kind::Team, Some(peer_target(user)), name, body, Some(face));
        }
    }

    /// A click on a notice about a person: their conversation, in the window in front.
    pub(super) fn show_peer(&mut self, ctx: &egui::Context, user: u64) {
        self.cli.open = false;
        self.bot_editor = None;
        self.settings_open = false;
        self.source_sidebar = false;
        self.teams.open = false;
        self.devices_sidebar = false;
        self.state.code_mode = false;
        self.pane_max = false;
        self.code.file_front = false;
        self.bot_sidebar = false;
        if self.state.bot.active().is_some() {
            let mut bots = self.state.bot.clone();
            bots.enabled = false;
            self.switch_bots(bots);
        }
        self.show_sidebar();
        self.direct.select(Some(user));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bots_picture_becomes_a_round_png_for_the_system_notification() {
        let path = face_file(&Face::Bot(3)).expect("a file");
        let image = image::open(&path).unwrap().to_rgba8();
        assert_eq!((image.width(), image.height()), (128, 128));
        // the corner is clear, the middle is not
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert_eq!(image.get_pixel(64, 64)[3], 255);
        // another bot, another file; a person with no picture has none
        assert_ne!(Some(path), face_file(&Face::Bot(4)));
        assert!(face_file(&Face::Person(None)).is_none());
    }

    #[test]
    fn each_kind_has_its_own_sound() {
        let sounds = [Kind::Team.sound(), Kind::TeamNews.sound(), Kind::Bot.sound()];
        assert!(sounds[0] != sounds[1] && sounds[1] != sounds[2] && sounds[0] != sounds[2]);
    }
}

//! The right-click menu every file in the window shares: open it beside the conversation, find it in the
//! explorer or the file manager, copy its path. The menu is drawn where the file is (a card, a tab, a row);
//! what needs the app (the side pane, the explorer) goes into a queue the app empties once a frame.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

use crate::i18n::tr;

/// What the menu asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum FileCmd {
    /// Show the file in the side pane (in the editor when the side pane is not there).
    OpenSide(PathBuf),
    /// Show the file in a window of its own beside the main one (see `file_win`).
    OpenWindow(PathBuf),
    /// Switch to the explorer and select the file in its tree.
    RevealInExplorer(PathBuf),
    /// 在侧边打开文件，并把光标放到指定行（从 1 起）。
    OpenAt(PathBuf, usize),
}

fn roots_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-roots")
}

fn queue_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-queue")
}

/// The folders of all projects, so that a menu can tell which project a file is in.
pub fn publish_roots(ctx: &egui::Context, roots: Vec<PathBuf>) {
    ctx.data_mut(|d| d.insert_temp(roots_id(), roots));
}

/// The path of `path` inside the project folder that holds it.
pub fn relative(ctx: &egui::Context, path: &Path) -> Option<PathBuf> {
    let roots: Vec<PathBuf> = ctx.data_mut(|d| d.get_temp(roots_id())).unwrap_or_default();
    // the deepest folder wins when projects are nested
    roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.components().count()).and_then(|r| path.strip_prefix(r).ok()).map(Path::to_path_buf)
}

pub fn request(ctx: &egui::Context, cmd: FileCmd) {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with::<Vec<FileCmd>>(queue_id(), Vec::new).push(cmd));
}

pub fn take_cmds(ctx: &egui::Context) -> Vec<FileCmd> {
    ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_insert_with::<Vec<FileCmd>>(queue_id(), Vec::new)))
}

fn hover_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-hover")
}

/// Ctrl+Enter (⌃⏎).
pub fn open_side_key() -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::CTRL, Key::Enter)
}

/// Alt+Cmd+R (⌥⌘R).
pub fn reveal_key() -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::COMMAND), Key::R)
}

/// Alt+Cmd+C (⌥⌘C).
pub fn copy_path_key() -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::COMMAND), Key::C)
}

/// Alt+Shift+Cmd+C (⌥⇧⌘C).
pub fn copy_relative_key() -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::SHIFT).plus(Modifiers::COMMAND), Key::C)
}

/// Notes that the pointer is over the file of `resp` this frame: the keys of the menu act on it.
pub fn hover(resp: &egui::Response, path: &Path) {
    if resp.hovered() {
        resp.ctx.data_mut(|d| d.insert_temp(hover_id(), path.to_path_buf()));
    }
}

/// The file the pointer was over in the last frame (read once).
pub fn take_hover(ctx: &egui::Context) -> Option<PathBuf> {
    ctx.data_mut(|d| {
        let v = d.get_temp::<PathBuf>(hover_id());
        d.remove::<PathBuf>(hover_id());
        v
    })
}

fn press_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-press")
}

fn claim_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-claim")
}

/// The conversation opens its own message menu on a right press. It tells here where the press was, so that a
/// file under it can answer with its own menu instead (see `claimed`); each frame starts without a claim.
pub fn publish_press(ctx: &egui::Context, at: Option<egui::Pos2>) {
    ctx.data_mut(|d| {
        d.insert_temp(press_id(), at);
        d.insert_temp(claim_id(), false);
    });
}

/// Whether a file took the press of this frame, or a viewer covers the conversation: the message menu then stays shut.
pub fn claimed(ctx: &egui::Context) -> bool {
    // a viewer drawn this frame or the last one (the messages above it are laid out before it is drawn)
    let covered = ctx.data_mut(|d| d.get_temp::<u64>(cover_id())).is_some_and(|n| n + 1 >= ctx.cumulative_frame_nr());
    covered || ctx.data_mut(|d| d.get_temp::<bool>(claim_id())).unwrap_or(false)
}

fn cover_id() -> egui::Id {
    egui::Id::NULL.with("v9-file-menu-cover")
}

/// Notes that a viewer covers the window this frame; see `claimed`.
pub fn note_cover(ctx: &egui::Context) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(cover_id(), frame));
}

/// A file's menu on `resp`, and the file noted for the keys. A right press on a file in the conversation
/// opens it at once, and keeps the message menu from opening over it.
pub fn attach(resp: &egui::Response, path: &Path) {
    hover(resp, path);
    let command = press_command(resp);
    egui::Popup::menu(resp).open_memory(command).at_pointer_fixed().show(|ui| file_menu(ui, path));
}

/// Whether the menu on `resp` opens or closes this frame. A right press here is claimed, so the message menu stays shut.
fn press_command(resp: &egui::Response) -> Option<egui::SetOpenCommand> {
    let ctx = &resp.ctx;
    let press: Option<egui::Pos2> = ctx.data_mut(|d| d.get_temp::<Option<egui::Pos2>>(press_id())).flatten();
    let pressed_here = press.is_some_and(|at| resp.rect.contains(at) && resp.contains_pointer());
    if pressed_here {
        ctx.data_mut(|d| d.insert_temp(claim_id(), true));
    }
    if resp.secondary_clicked() || pressed_here {
        Some(egui::SetOpenCommand::Bool(true))
    } else if resp.clicked() {
        // a click on the thing itself puts the menu away
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    }
}

/// A picture a menu can put on the clipboard. It is decoded only when copied, at its original size.
#[derive(Clone, Copy, Debug)]
pub enum Pic<'a> {
    /// A sent picture: base64 of the image file.
    Data(&'a str),
    /// A picture file on this computer.
    File(&'a Path),
    /// Pixels already in hand.
    Pixels(&'a egui::ColorImage),
}

impl Pic<'_> {
    fn pixels(self) -> Option<egui::ColorImage> {
        match self {
            Pic::Data(data) => {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(data).ok().and_then(|b| crate::attach::decode_bytes(&b).ok())
            }
            Pic::File(path) => crate::attach::decode_file(path).ok(),
            Pic::Pixels(img) => Some(img.clone()),
        }
    }
}

/// Puts the picture on the clipboard; false when it cannot be read.
pub fn copy_image(ctx: &egui::Context, pic: Pic) -> bool {
    match pic.pixels() {
        Some(img) => {
            ctx.copy_image(img);
            true
        }
        None => false,
    }
}

/// Ctrl/Cmd+C was pressed this frame (egui turns it into a copy event).
pub fn copy_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
}

/// A picture's right-click menu on `resp`: "Copy image", and for a file of this computer the file's own entries
/// below it. Like `attach`, a right press opens it at once and keeps the message menu shut.
pub fn attach_image(resp: &egui::Response, pic: Pic, path: Option<&Path>) {
    if let Some(path) = path {
        hover(resp, path);
    }
    let command = press_command(resp);
    egui::Popup::menu(resp).open_memory(command).at_pointer_fixed().show(|ui| {
        crate::theme::menu_look(ui);
        ui.set_min_width(260.0);
        if ui.add(egui::Button::new(tr("Copy image"))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            copy_image(ui.ctx(), pic);
            ui.close();
        }
        if let Some(path) = path {
            ui.separator();
            file_menu(ui, path);
        }
    });
}

/// 正文里的文件链接：对着链接右键，弹出和文件卡片一样的菜单。
/// `over` 是指针此刻指着的本机文件（没有就是 `None`）；菜单打开后记住它，指针移开也不变。
pub fn attach_link(resp: &egui::Response, over: Option<&Path>) {
    let ctx = &resp.ctx;
    let key = resp.id.with("file-link-menu");
    let mut command = None;
    if let Some(path) = over {
        // 菜单的快捷键作用于指针下的文件（别的控件叠在上方时 egui 不算悬停，所以这里直接记下）
        ctx.data_mut(|d| d.insert_temp(hover_id(), path.to_path_buf()));
        let press: Option<egui::Pos2> = ctx.data_mut(|d| d.get_temp::<Option<egui::Pos2>>(press_id())).flatten();
        if press.is_some_and(|at| resp.rect.contains(at)) {
            // 这一下右键归文件菜单，消息自己的菜单不再打开
            ctx.data_mut(|d| {
                d.insert_temp(claim_id(), true);
                d.insert_temp(key, path.to_path_buf());
            });
            command = Some(egui::SetOpenCommand::Bool(true));
        }
    }
    let shown: Option<PathBuf> = ctx.data_mut(|d| d.get_temp(key));
    if let Some(path) = shown {
        egui::Popup::menu(resp).open_memory(command).at_pointer_fixed().show(|ui| file_menu(ui, &path));
    }
}

/// Does what the keys of the menu say to `path`; true when one was pressed (and is taken from the input).
pub fn run_keys(ctx: &egui::Context, path: &Path) -> bool {
    // Return in a text box is a new line: its keys are left alone while one is being typed in
    let typing = ctx.egui_wants_keyboard_input();
    // the longer chord first: Alt+Cmd+C is part of Alt+Shift+Cmd+C
    if ctx.input_mut(|i| i.consume_shortcut(&copy_relative_key())) {
        if let Some(r) = relative(ctx, path) {
            ctx.copy_text(r.display().to_string());
        }
        return true;
    }
    if ctx.input_mut(|i| i.consume_shortcut(&copy_path_key())) {
        ctx.copy_text(path.display().to_string());
        return true;
    }
    if ctx.input_mut(|i| i.consume_shortcut(&reveal_key())) {
        crate::code::open_external(path, true);
        return true;
    }
    if !typing && ctx.input_mut(|i| i.consume_shortcut(&open_side_key())) {
        request(ctx, FileCmd::OpenSide(path.to_path_buf()));
        return true;
    }
    false
}

/// The menu of a file: put it in `response.context_menu(|ui| file_menu(ui, &path))`.
pub fn file_menu(ui: &mut egui::Ui, path: &Path) {
    crate::theme::menu_look(ui);
    ui.set_min_width(260.0);
    let ctx = ui.ctx().clone();
    let rel = relative(&ctx, path);
    let item = |ui: &mut egui::Ui, text: &str, key: Option<KeyboardShortcut>, enabled: bool| -> bool {
        let mut button = egui::Button::new(text);
        if let Some(k) = key {
            button = button.shortcut_text(ctx.format_shortcut(&k));
        }
        ui.add_enabled(enabled, button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    };
    if item(ui, tr("Open to the side"), Some(open_side_key()), true) {
        request(&ctx, FileCmd::OpenSide(path.to_path_buf()));
        ui.close();
    }
    if item(ui, tr("Open in a window"), None, true) {
        request(&ctx, FileCmd::OpenWindow(path.to_path_buf()));
        ui.close();
    }
    if item(ui, tr("Reveal in Explorer view"), None, rel.is_some()) {
        request(&ctx, FileCmd::RevealInExplorer(path.to_path_buf()));
        ui.close();
    }
    if item(ui, if cfg!(target_os = "macos") { tr("Reveal in Finder") } else { tr("Reveal in file manager") }, Some(reveal_key()), true) {
        crate::code::open_external(path, true);
        ui.close();
    }
    ui.separator();
    if item(ui, tr("Copy path"), Some(copy_path_key()), true) {
        ctx.copy_text(path.display().to_string());
        ui.close();
    }
    if item(ui, tr("Copy relative path"), Some(copy_relative_key()), rel.is_some()) {
        if let Some(r) = &rel {
            ctx.copy_text(r.display().to_string());
        }
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_a_picture_hands_its_original_pixels_to_the_clipboard() {
        use base64::Engine;
        let big = egui::ColorImage::filled([3000, 1500], egui::Color32::from_rgb(200, 50, 50));
        // what the history keeps of a sent picture: the original size (the copy sent to the agent is scaled)
        let sent = crate::attach::prepare(&big).unwrap().original;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        std::fs::write(&file, base64::engine::general_purpose::STANDARD.decode(&sent).unwrap()).unwrap();
        let ctx = egui::Context::default();
        let copied = |pic: Pic| {
            let mut ok = false;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| ok = copy_image(ui.ctx(), pic));
            out.textures_delta.clear();
            let image = out.platform_output.commands.into_iter().find_map(|c| match c {
                egui::OutputCommand::CopyImage(img) => Some(img),
                _ => None,
            });
            (ok, image)
        };
        for pic in [Pic::Data(&sent), Pic::File(&file), Pic::Pixels(&big)] {
            let (ok, image) = copied(pic);
            assert!(ok);
            assert_eq!(image.unwrap().size, [3000, 1500]);
        }
        let (ok, image) = copied(Pic::Data("not a picture"));
        assert!(!ok && image.is_none());
    }

    #[test]
    fn a_file_is_relative_to_the_deepest_project_folder_that_holds_it() {
        let ctx = egui::Context::default();
        publish_roots(&ctx, vec![PathBuf::from("/w"), PathBuf::from("/w/app"), PathBuf::from("/other")]);
        assert_eq!(relative(&ctx, Path::new("/w/app/src/a.rs")), Some(PathBuf::from("src/a.rs")));
        assert_eq!(relative(&ctx, Path::new("/w/readme.md")), Some(PathBuf::from("readme.md")));
        assert_eq!(relative(&ctx, Path::new("/elsewhere/a.rs")), None);
    }

    #[test]
    fn the_keys_are_the_ones_the_menu_shows() {
        let ctx = egui::Context::default();
        // the fonts exist after the first frame
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let shown: Vec<String> = [open_side_key(), reveal_key(), copy_path_key(), copy_relative_key()].iter().map(|k| ctx.format_shortcut(k)).collect();
        assert!(shown.iter().all(|s| !s.is_empty()));
        // four different chords, the long one told from the short one
        let mut all = shown.clone();
        all.dedup();
        assert_eq!(all.len(), 4, "{shown:?}");
    }

    #[test]
    fn a_right_press_on_a_file_link_opens_the_file_menu_and_keeps_the_message_menu_shut() {
        let ctx = egui::Context::default();
        let at = egui::pos2(40.0, 30.0);
        let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0)));
        // 一帧：指针在链接上，`press` 是这一帧的右键位置；返回（这次右键被文件菜单收下，菜单已打开）
        let frame = |events: Vec<egui::Event>, press: Option<egui::Pos2>, over: bool| {
            let (mut taken, mut open) = (false, false);
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
                publish_press(ui.ctx(), press);
                let (_, resp) = ui.allocate_exact_size(egui::vec2(120.0, 60.0), egui::Sense::hover());
                attach_link(&resp, over.then_some(Path::new("/w/src/a.rs")));
                taken = claimed(ui.ctx());
                open = egui::Popup::is_id_open(ui.ctx(), resp.id.with("popup"));
            });
            out.textures_delta.clear();
            (taken, open)
        };
        frame(vec![egui::Event::PointerMoved(at)], None, true);
        // 没按右键、或按在别处：什么都不发生
        assert_eq!(frame(vec![], None, true), (false, false));
        assert_eq!(frame(vec![], Some(egui::pos2(250.0, 190.0)), true), (false, false));
        // 按在链接上：右键归文件菜单，菜单打开，并且之后的帧里一直开着
        assert_eq!(frame(vec![], Some(at), true), (true, true));
        assert!(frame(vec![], None, false).1);
    }

    #[test]
    fn the_key_copies_the_path_of_the_file_under_the_pointer() {
        let ctx = egui::Context::default();
        publish_roots(&ctx, vec![PathBuf::from("/w")]);
        let press = |ctx: &egui::Context, k: KeyboardShortcut| {
            let ev = egui::Event::Key { key: k.logical_key, physical_key: None, pressed: true, repeat: false, modifiers: k.modifiers };
            let input = egui::RawInput { events: vec![ev], ..Default::default() };
            let mut copied = None;
            let mut out = ctx.run_ui(input, |ui| {
                let _ = ui;
                run_keys(ui.ctx(), Path::new("/w/src/a.rs"));
            });
            out.textures_delta.clear();
            for c in &out.platform_output.commands {
                if let egui::OutputCommand::CopyText(t) = c {
                    copied = Some(t.clone());
                }
            }
            copied
        };
        assert_eq!(press(&ctx, copy_path_key()).as_deref(), Some("/w/src/a.rs"));
        assert_eq!(press(&ctx, copy_relative_key()).as_deref(), Some("src/a.rs"));
    }

    #[test]
    fn a_right_press_on_a_file_in_the_conversation_is_the_files_to_answer() {
        let ctx = egui::Context::default();
        let at = egui::pos2(40.0, 30.0);
        let screen = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0)));
        let frame = |events: Vec<egui::Event>, press: Option<egui::Pos2>| {
            let mut claimed = false;
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: screen, ..Default::default() }, |ui| {
                publish_press(ui.ctx(), press);
                let (_, resp) = ui.allocate_exact_size(egui::vec2(120.0, 60.0), egui::Sense::click());
                attach(&resp, Path::new("/w/a.txt"));
                claimed = super::claimed(ui.ctx());
            });
            out.textures_delta.clear();
            claimed
        };
        // the pointer is over the file; a press elsewhere is none of its business
        frame(vec![egui::Event::PointerMoved(at)], None);
        assert!(!frame(vec![], Some(egui::pos2(250.0, 190.0))));
        assert!(!frame(vec![], None));
        // the press on it is taken
        assert!(frame(vec![], Some(at)));
    }

    #[test]
    fn requests_come_out_once_in_order() {
        let ctx = egui::Context::default();
        request(&ctx, FileCmd::OpenSide("/a".into()));
        request(&ctx, FileCmd::RevealInExplorer("/b".into()));
        assert_eq!(take_cmds(&ctx), vec![FileCmd::OpenSide("/a".into()), FileCmd::RevealInExplorer("/b".into())]);
        assert!(take_cmds(&ctx).is_empty());
    }
}

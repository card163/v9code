// a release build on Windows is a GUI app: no console window opens behind it
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use v9_client::{store, ui};

// Launch local Cargo builds from a bundle so macOS sees the app name and icon.
#[cfg(target_os = "macos")]
fn launch_local_bundle() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let exe = std::env::current_exe()?;
    if !exe.ends_with("v9-client") {
        return Ok(());
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize()?;
    let target = root.join("target");
    if exe != target.join("debug/v9-client") && exe != target.join("release/v9-client") {
        return Ok(());
    }
    let bundled = exe.with_file_name("V9 Code.app").join("Contents/MacOS/V9 Code");
    let script = root.join("assets/make-app.sh");
    let built = std::fs::metadata(&bundled).and_then(|m| m.modified()).ok();
    if !bundled.with_file_name("v9-helper").is_file()
        || built < Some(exe.with_file_name("v9-helper").metadata()?.modified()?)
        || built < Some(exe.metadata()?.modified()?) || built < Some(script.metadata()?.modified()?) {
        let status = Command::new(script).arg(&exe).arg("--local-run").status()?;
        if !status.success() {
            return Err(std::io::Error::other("failed to build V9 Code.app"));
        }
    }
    Err(Command::new(bundled).args(std::env::args_os().skip(1)).exec())
}

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "macos")]
    if let Err(err) = launch_local_bundle() {
        eprintln!("Could not launch V9 Code.app, continuing directly: {err}");
    }
    let path = std::env::var_os("V9_STATE").map(std::path::PathBuf::from).unwrap_or_else(store::default_path);
    // one SQLite file for what the program keeps in a database (connections, CLI monitors), named here for both
    store::use_database(store::choose_database(std::env::var_os("V9_CLIENT_DB"), &path));
    let state = store::load(&path);
    let size = state.window_size.unwrap_or([1100.0, 760.0]);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("V9 Code")
        .with_inner_size(size)
        .with_min_inner_size([640.0, 420.0])
        .with_maximized(state.window_maximized);
    // macOS: the window's own title bar goes; the app draws its top bar under the window buttons
    #[cfg(target_os = "macos")]
    {
        viewport = viewport.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false);
    }
    // Windows: no system title bar either; the top strip carries the tabs and the app draws the
    // minimise / maximise / close buttons (ui::window_caption)
    #[cfg(windows)]
    {
        viewport = viewport.with_decorations(false);
    }
    // the app icon, for the window and the task switcher
    if let Ok(img) = image::load_from_memory(include_bytes!("../../../assets/icon-256.png")) {
        let img = img.to_rgba8();
        viewport = viewport.with_icon(eframe::egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() });
    }
    eframe::run_native(
        "V9 Code",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            #[cfg(windows)]
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
                if let Ok(RawWindowHandle::Win32(window)) = cc.window_handle().map(|h| h.as_raw()) {
                    let corner = DWMWCP_ROUND;
                    // SAFETY: the creation context owns the live HWND and DWM copies the value.
                    // Older Windows versions ignore this optional Windows 11 preference.
                    unsafe {
                        DwmSetWindowAttribute(window.hwnd.get() as _, DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                            std::ptr::from_ref(&corner).cast(), std::mem::size_of_val(&corner) as u32);
                    }
                }
            }
            ui::install_fonts_with(&cc.egui_ctx, &state.editor_font);
            v9_client::theme::install(&cc.egui_ctx);
            match std::env::var("V9_THEME").as_deref() {
                Ok("dark") => cc.egui_ctx.set_theme(eframe::egui::ThemePreference::Dark),
                Ok("light") => cc.egui_ctx.set_theme(eframe::egui::ThemePreference::Light),
                _ => {}
            }
            Ok(Box::new(ui::App::from_state(cc.egui_ctx.clone(), path, state)))
        }),
    )
}

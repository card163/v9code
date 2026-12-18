// a release build on Windows is a GUI app: no console window opens behind it
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use v9_client::{store, ui};

fn main() -> eframe::Result<()> {
    let path = std::env::var_os("V9_STATE").map(std::path::PathBuf::from).unwrap_or_else(store::default_path);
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
            ui::install_fonts(&cc.egui_ctx);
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

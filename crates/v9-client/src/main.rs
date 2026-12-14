use v9_client::{store, ui};

fn main() -> eframe::Result<()> {
    let path = std::env::var_os("V9_STATE").map(std::path::PathBuf::from).unwrap_or_else(store::default_path);
    let viewport = eframe::egui::ViewportBuilder::default().with_title("V9 Code").with_inner_size([1100.0, 760.0]).with_min_inner_size([640.0, 420.0]);
    eframe::run_native(
        "V9 Code",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| {
            ui::install_fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(cc.egui_ctx.clone(), path)))
        }),
    )
}

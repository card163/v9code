//! Settings > Speech recognition: the Whisper models, downloaded and picked here. A pick is used by the
//! next recognition, with no restart.
use super::settings_widgets::setting_row;
use super::widgets::dialog_button;
use super::*;

impl App {
    pub(super) fn settings_voice(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let download = crate::voice::download_state();
        if download.as_ref().is_some_and(|d| d.running) {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
        let active = crate::voice::active_model().id;
        ui.label(RichText::new(tr("Speech to text runs on this computer: dictation here, and hold-to-talk from the phone. A larger model hears more accurately but is slower and uses more memory. A model you pick is used from the next recognition on.")).color(p.weak));
        ui.add_space(8.0);
        // what was clicked: (model id, 0 use, 1 download, 2 delete, 3 cancel)
        let mut act: Option<(&'static str, u8)> = None;
        for m in crate::voice::MODELS.iter() {
            let installed = crate::voice::installed(m.id);
            let running = download.as_ref().filter(|d| d.running && d.id == m.id);
            let failed = download.as_ref().filter(|d| !d.running && d.id == m.id).and_then(|d| d.error.clone());
            let size = if m.size_mb >= 1000 { format!("{:.1} GB", m.size_mb as f32 / 1024.0) } else { format!("{} MB", m.size_mb) };
            let mut about = format!("{} · {}", size, tr(m.about));
            if let Some(e) = &failed {
                about.push_str(&format!("\n{}: {}", tr("Download failed"), e));
            }
            setting_row(ui, p, &format!("{}{}", tr(m.name), if m.id == active { format!("  ·  {}", tr("In use")) } else { String::new() }), &about, |ui| {
                if let Some(d) = running {
                    if dialog_button(ui, tr("Cancel"), true).clicked() {
                        act = Some((m.id, 3));
                    }
                    let mb = d.done / (1 << 20);
                    let text = if d.done == 0 {
                        tr("Connecting…").to_string()
                    } else if let Some(percent) = (d.done * 100).checked_div(d.total) {
                        format!("{}%  ({} MB)", percent.min(100), mb)
                    } else {
                        format!("{mb} MB")
                    };
                    ui.label(RichText::new(text).color(p.weak));
                } else if installed {
                    if dialog_button(ui, tr("Delete"), true).clicked() {
                        act = Some((m.id, 2));
                    }
                    if m.id != active && dialog_button(ui, tr("Use"), true).clicked() {
                        act = Some((m.id, 0));
                    }
                } else if dialog_button(ui, tr("Download"), download.as_ref().is_none_or(|d| !d.running)).clicked() {
                    act = Some((m.id, 1));
                }
            });
        }
        if let Some((id, what)) = act {
            match what {
                0 | 1 => {
                    // a model being downloaded is picked at once: it takes over when it is complete
                    self.state.voice_model = id.to_string();
                    crate::voice::set_selected(id);
                    if what == 1 {
                        crate::voice::download_model(id);
                    }
                    self.dirty = true;
                }
                2 => crate::voice::delete_model(id),
                _ => crate::voice::cancel_download(),
            }
        }
    }
}

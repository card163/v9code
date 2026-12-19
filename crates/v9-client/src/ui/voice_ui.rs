//! The voice input controls.

use super::*;

/// Success, failure or progress for a tool call.
pub(super) enum VoiceAct {
    Dictate,
    /// Started by pressing the microphone button in hold-to-record mode.
    DictateHold,
    Finish,
    Lang(&'static str),
    Device(String),
    Hold(bool),
    /// The menu opened: look for microphones again.
    Refresh,
}

pub(super) struct VoiceUi<'a> {
    pub(super) phase: crate::voice::Phase,
    pub(super) level: f32,
    pub(super) lang: &'a str,
    pub(super) devices: &'a [String],
    pub(super) device: &'a str,
    pub(super) hold: bool,
    pub(super) held: bool,
}

/// Voice input at the right of the box: microphone (dictate), waveform, and a menu with the
/// microphone, the language and hold-to-record; while it runs, one pill shows what is going on.
pub(super) fn voice_controls(ui: &mut egui::Ui, v: &VoiceUi, p: &theme::Palette) -> Option<VoiceAct> {
    use crate::voice::Phase;
    let (phase, level, lang) = (v.phase, v.level, v.lang);
    let mut act = None;
    if phase != Phase::Idle {
        let label = match phase {
            Phase::Downloading(n) => trf("Downloading the voice model {}%", &[&n.to_string()]),
            Phase::Transcribing => tr("Transcribing…").to_string(),
            _ if v.held => tr("Listening. Let go to finish").to_string(),
            _ => tr("Listening. Click to finish").to_string(),
        };
        let galley = ui.painter().layout_no_wrap(label.clone(), egui::FontId::proportional(13.0), p.weak);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 58.0, 30.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(r, 15.0, if resp.hovered() { p.line } else { p.bubble });
        let c = r.left_center() + egui::vec2(20.0, 0.0);
        if phase == Phase::Recording {
            let t = ui.input(|i| i.time) as f32;
            // bars that keep moving even in silence, and grow with the voice
            let amp = (0.3 + level * 2.0).min(1.0);
            for k in 0..5 {
                let wob = ((t * 6.0 + k as f32 * 1.1).sin() * 0.5 + 0.5) * 0.8 + 0.2;
                let h = 4.0 + 14.0 * amp * wob;
                let x = c.x + (k as f32 - 2.0) * 4.5;
                ui.painter().line_segment([egui::pos2(x, c.y - h / 2.0), egui::pos2(x, c.y + h / 2.0)], egui::Stroke::new(2.4, Color32::from_rgb(217, 70, 60)));
            }
            ui.ctx().request_repaint();
        } else {
            ui.put(egui::Rect::from_center_size(c, egui::vec2(16.0, 16.0)), icons::spinner(p.weak));
        }
        ui.painter().galley(r.left_center() + egui::vec2(40.0, -galley.size().y / 2.0), galley, p.weak);
        let let_go = v.held && phase == Phase::Recording && !ui.input(|i| i.pointer.any_down());
        if resp.clicked() || let_go {
            act = Some(VoiceAct::Finish);
        }
        return act;
    }
    ui.spacing_mut().item_spacing.x = 0.0;
    let mic = icons::button(ui, Icon::Mic, if v.hold { tr("Hold to dictate") } else { tr("Dictate") }, false, p);
    if v.hold {
        if mic.is_pointer_button_down_on() {
            act = Some(VoiceAct::DictateHold);
        }
    } else if mic.clicked() {
        act = Some(VoiceAct::Dictate);
    }
    if icons::button(ui, Icon::Wave, tr("Voice input"), false, p).clicked() {
        act = Some(VoiceAct::Dictate);
    }
    let (r, more) = ui.allocate_exact_size(egui::vec2(18.0, 30.0), egui::Sense::click());
    let more = more.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr("Dictation settings"));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "\u{2304}", egui::FontId::proportional(15.0), if more.hovered() { p.text } else { p.weak });
    if more.clicked() {
        act = Some(VoiceAct::Refresh);
    }
    egui::Popup::menu(&more).align(egui::RectAlign::TOP_END).gap(8.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).frame(egui::Frame::menu(ui.style()).corner_radius(16).inner_margin(Margin::same(8))).show(|ui| {
        ui.set_width(280.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(tr("Microphone")).small().color(p.weak));
        let default_name = crate::voice::default_device().unwrap_or_default();
        let default_label = if default_name.is_empty() { tr("System default").to_string() } else { format!("{} - {}", tr("Default"), default_name) };
        if menu_choice(ui, &default_label, v.device.is_empty(), p) {
            act = Some(VoiceAct::Device(String::new()));
            ui.close();
        }
        for d in v.devices.iter() {
            if menu_choice(ui, d, v.device == d, p) {
                act = Some(VoiceAct::Device(d.clone()));
                ui.close();
            }
        }
        ui.separator();
        let current = match lang {
            "zh" => "中文",
            "en" => "English",
            "ja" => "日本語",
            _ => tr("Auto"),
        };
        // the languages unfold right under the row: a submenu popup would close its parent when
        // clicked, so nothing could be picked
        let open_id = egui::Id::NULL.with("voice-lang-open");
        let open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
        let (row, _) = menu_value_row(ui, tr("Language"), current, p);
        if row.clicked() {
            ui.data_mut(|d| d.insert_temp(open_id, !open));
        }
        if open {
            for (code, name) in [("", tr("Detect language")), ("zh", "中文"), ("en", "English"), ("ja", "日本語")] {
                if menu_choice(ui, name, lang == code, p) {
                    // the menu stays open: the check mark moves to the new choice
                    act = Some(VoiceAct::Lang(code));
                }
            }
        }
        // hold to record: a switch
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_filled(rect, 8.0, p.bubble);
        }
        ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, tr("Hold to record"), egui::TextStyle::Body.resolve(ui.style()), p.text);
        let sw = egui::Rect::from_center_size(rect.right_center() - egui::vec2(30.0, 0.0), egui::vec2(40.0, 24.0));
        ui.painter().rect_filled(sw, 12.0, if v.hold { p.accent } else { p.line });
        let knob = if v.hold { sw.right_center() - egui::vec2(12.0, 0.0) } else { sw.left_center() + egui::vec2(12.0, 0.0) };
        ui.painter().circle_filled(knob, 9.0, Color32::WHITE);
        if resp.clicked() {
            act = Some(VoiceAct::Hold(!v.hold));
        }
    });
    ui.spacing_mut().item_spacing.x = 6.0;
    act
}

//! The emoji of the reactions as pictures (Twemoji, CC-BY 4.0): the font of the window has no coloured ones.
use super::super::*;

/// The emoji, by the bar of the menu: the first seven are on the bar, all are in the grid under its arrow.
pub(super) const EMOJI: &[(&str, &[u8])] = &[
    ("❤️", include_bytes!("../../../assets/emoji/2764.png")),
    ("👍", include_bytes!("../../../assets/emoji/1f44d.png")),
    ("👎", include_bytes!("../../../assets/emoji/1f44e.png")),
    ("🔥", include_bytes!("../../../assets/emoji/1f525.png")),
    ("🥰", include_bytes!("../../../assets/emoji/1f970.png")),
    ("👏", include_bytes!("../../../assets/emoji/1f44f.png")),
    ("😁", include_bytes!("../../../assets/emoji/1f601.png")),
    ("🎉", include_bytes!("../../../assets/emoji/1f389.png")),
    ("😂", include_bytes!("../../../assets/emoji/1f602.png")),
    ("😮", include_bytes!("../../../assets/emoji/1f62e.png")),
    ("😢", include_bytes!("../../../assets/emoji/1f622.png")),
    ("🙏", include_bytes!("../../../assets/emoji/1f64f.png")),
    ("👌", include_bytes!("../../../assets/emoji/1f44c.png")),
    ("🤔", include_bytes!("../../../assets/emoji/1f914.png")),
    ("😡", include_bytes!("../../../assets/emoji/1f621.png")),
    ("💯", include_bytes!("../../../assets/emoji/1f4af.png")),
    ("🙌", include_bytes!("../../../assets/emoji/1f64c.png")),
    ("🤝", include_bytes!("../../../assets/emoji/1f91d.png")),
    ("😍", include_bytes!("../../../assets/emoji/1f60d.png")),
    ("😎", include_bytes!("../../../assets/emoji/1f60e.png")),
    ("🥳", include_bytes!("../../../assets/emoji/1f973.png")),
    ("😭", include_bytes!("../../../assets/emoji/1f62d.png")),
    ("😱", include_bytes!("../../../assets/emoji/1f631.png")),
    ("🤣", include_bytes!("../../../assets/emoji/1f923.png")),
    ("💪", include_bytes!("../../../assets/emoji/1f4aa.png")),
    ("✅", include_bytes!("../../../assets/emoji/2705.png")),
    ("❌", include_bytes!("../../../assets/emoji/274c.png")),
];

/// How many are on the bar.
pub(super) const BAR: usize = 7;

/// The picture of an emoji, made into a texture once.
pub(super) fn texture(ctx: &egui::Context, emoji: &str) -> Option<egui::TextureHandle> {
    let key = egui::Id::NULL.with(("emoji-picture", emoji));
    if let Some(t) = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    let bytes = EMOJI.iter().find(|(e, _)| *e == emoji).map(|(_, b)| *b);
    let t = bytes.and_then(|b| attach::decode_bytes(b).ok()).map(|img| ctx.load_texture("emoji", img, egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

/// The emoji at this size, at the place `rect` (a grey square when it is not one of ours).
pub(super) fn paint(ui: &egui::Ui, emoji: &str, rect: egui::Rect) {
    match texture(ui.ctx(), emoji) {
        Some(t) => egui::Image::new((t.id(), rect.size())).paint_at(ui, rect),
        None => {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, emoji, egui::FontId::proportional(rect.height() * 0.8), ui.visuals().text_color());
        }
    }
}

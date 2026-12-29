//! The menu of a message (right click): a bar of emoji to answer it with, and under it what can be done with it.
use super::{emoji, history::Message};
use super::super::*;

/// The menu that is open: for which message, where, and which of its parts are unfolded.
pub(super) struct Open {
    pub id: String,
    pub pos: egui::Pos2,
    /// The grid of all the emoji under the bar.
    pub more: bool,
    /// The list of people to send the message on to.
    pub forwarding: bool,
    /// Opened this frame: the press that opened it is not a click away from it.
    pub fresh: bool,
}

/// What was chosen in the menu.
pub(super) enum Pick {
    React(Option<String>),
    Reply,
    Copy,
    Edit,
    Pin(bool),
    Forward(u64),
    Choose,
    Delete,
}

/// How a shortcut reads on this system.
fn key_hint(letter: char) -> String {
    if cfg!(target_os = "macos") { format!("⌘{letter}") } else { format!("Ctrl+{letter}") }
}

struct Look {
    card: egui::Color32,
    line: egui::Color32,
    ink: egui::Color32,
    weak: egui::Color32,
    hover: egui::Color32,
    danger: egui::Color32,
}

fn look(ui: &egui::Ui) -> Look {
    if ui.visuals().dark_mode {
        Look { card: egui::Color32::from_rgb(38, 38, 40), line: egui::Color32::from_rgb(66, 66, 70), ink: egui::Color32::from_rgb(238, 238, 240), weak: egui::Color32::from_rgb(150, 150, 156), hover: egui::Color32::from_white_alpha(22), danger: egui::Color32::from_rgb(255, 69, 58) }
    } else {
        Look { card: egui::Color32::WHITE, line: egui::Color32::from_rgb(222, 224, 228), ink: egui::Color32::from_rgb(28, 28, 30), weak: egui::Color32::from_rgb(130, 134, 140), hover: egui::Color32::from_black_alpha(16), danger: egui::Color32::from_rgb(230, 55, 45) }
    }
}

/// One line of the menu: the icon, the words, and what the key for it is (or an arrow, for a list that opens).
fn row(ui: &mut egui::Ui, l: &Look, icon: Icon, text: &str, hint: &str, arrow: bool, danger: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, l.hover);
    }
    let ink = if danger { l.danger } else { l.ink };
    icons::paint_scaled(ui.painter(), icon, egui::pos2(rect.left() + 15.0, rect.center().y), ink, 0.72);
    ui.painter().text(egui::pos2(rect.left() + 33.0, rect.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(12.0), ink);
    if arrow {
        icons::paint_scaled(ui.painter(), Icon::ChevronRight, egui::pos2(rect.right() - 12.0, rect.center().y), l.weak, 0.65);
    } else if !hint.is_empty() {
        ui.painter().text(egui::pos2(rect.right() - 8.0, rect.center().y), egui::Align2::RIGHT_CENTER, hint, egui::FontId::proportional(10.5), l.weak);
    }
    resp
}

fn line(ui: &mut egui::Ui, l: &Look) {
    ui.add_space(1.5);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect.shrink2(egui::vec2(5.0, 0.0)), 0.0, l.line);
    ui.add_space(1.5);
}

/// Draws the menu of `message` and says what was picked. `people`: the others one can send it on to.
/// The menu is closed (`open` is emptied) by a pick, by Escape and by a click away from it.
pub(super) fn show(ctx: &egui::Context, open: &mut Option<Open>, message: &Message, people: &[(u64, String)]) -> Option<Pick> {
    let state = open.as_mut()?;
    let fresh = std::mem::take(&mut state.fresh);
    let mut pick = None;
    let mine_reaction = message.reactions.iter().find(|r| r.mine).map(|r| r.emoji.clone());
    let area = egui::Area::new(egui::Id::NULL.with("dm-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(state.pos)
        .constrain(true)
        .show(ctx, |ui| {
            let l = look(ui);
            ui.spacing_mut().item_spacing.y = 6.0;
            let shadow = egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: egui::Color32::from_black_alpha(70) };
            // the bar of emoji, with the arrow that opens all of them
            let bar = egui::Frame::new().fill(l.card).stroke(egui::Stroke::new(1.0, l.line)).corner_radius(21).inner_margin(egui::Margin::symmetric(7, 5)).shadow(shadow);
            bar.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (name, _) in emoji::EMOJI.iter().take(emoji::BAR) {
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(27.0, 27.0), egui::Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let chosen = mine_reaction.as_deref() == Some(*name);
                        if chosen || resp.hovered() {
                            ui.painter().circle_filled(rect.center(), 13.5, l.hover);
                        }
                        let size = if resp.hovered() { 23.0 } else { 20.0 };
                        emoji::paint(ui, name, egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(size)));
                        if resp.clicked() {
                            pick = Some(Pick::React(if chosen { None } else { Some((*name).to_string()) }));
                        }
                    }
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(25.0, 25.0), egui::Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().circle_filled(rect.center(), 12.5, if resp.hovered() { l.line } else { l.hover });
                    icons::paint_scaled(ui.painter(), if state.more { Icon::ChevronDown } else { Icon::ChevronDown }, rect.center(), l.ink, 0.7);
                    if resp.clicked() {
                        state.more = !state.more;
                    }
                });
                if state.more {
                    ui.add_space(6.0);
                    egui::Grid::new("dm-emoji-grid").spacing(egui::vec2(3.0, 3.0)).show(ui, |ui| {
                        for (n, (name, _)) in emoji::EMOJI.iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(egui::vec2(27.0, 27.0), egui::Sense::click());
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let chosen = mine_reaction.as_deref() == Some(*name);
                            if chosen || resp.hovered() {
                                ui.painter().circle_filled(rect.center(), 13.5, l.hover);
                            }
                            emoji::paint(ui, name, egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(20.0)));
                            if resp.clicked() {
                                pick = Some(Pick::React(if chosen { None } else { Some((*name).to_string()) }));
                            }
                            if (n + 1) % 7 == 0 {
                                ui.end_row();
                            }
                        }
                    });
                }
            });
            // what can be done with it
            egui::Frame::new().fill(l.card).stroke(egui::Stroke::new(1.0, l.line)).corner_radius(12).inner_margin(egui::Margin::symmetric(5, 5)).shadow(shadow).show(ui, |ui| {
                ui.set_width(176.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if row(ui, &l, Icon::Undo, "回复", &key_hint('R'), false, false).clicked() {
                    pick = Some(Pick::Reply);
                }
                line(ui, &l);
                if !message.text.is_empty() && row(ui, &l, Icon::Copy, "拷贝文本", &key_hint('C'), false, false).clicked() {
                    pick = Some(Pick::Copy);
                }
                if message.mine && !message.text.trim().is_empty() && message.files.is_empty() {
                    line(ui, &l);
                    if row(ui, &l, Icon::Edit, "编辑", &key_hint('E'), false, false).clicked() {
                        pick = Some(Pick::Edit);
                    }
                } else if !message.text.is_empty() {
                    line(ui, &l);
                }
                if row(ui, &l, Icon::Pin, if message.pinned { "取消置顶" } else { "置顶" }, "", false, false).clicked() {
                    pick = Some(Pick::Pin(!message.pinned));
                }
                if row(ui, &l, Icon::Share, "转发", "", true, false).clicked() {
                    state.forwarding = !state.forwarding;
                }
                if state.forwarding {
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        if people.is_empty() {
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new("没有可转发的对象").size(12.0).color(l.weak));
                        }
                        for (id, name) in people {
                            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 6.0, l.hover);
                            }
                            widgets::letter_face(ui.painter(), egui::Rect::from_center_size(egui::pos2(rect.left() + 23.0, rect.center().y), egui::Vec2::splat(16.0)), name);
                            ui.painter().text(egui::pos2(rect.left() + 38.0, rect.center().y), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(11.5), l.ink);
                            if resp.clicked() {
                                pick = Some(Pick::Forward(*id));
                            }
                        }
                    });
                }
                if row(ui, &l, Icon::Check, "选择", "", false, false).clicked() {
                    pick = Some(Pick::Choose);
                }
                line(ui, &l);
                if row(ui, &l, Icon::Trash, "删除", "", false, true).clicked() {
                    pick = Some(Pick::Delete);
                }
            });
        });
    // the keys the menu names
    if pick.is_none() {
        let (reply, copy, edit) = ctx.input_mut(|i| {
            let m = egui::Modifiers::COMMAND;
            (i.consume_key(m, egui::Key::R), i.consume_key(m, egui::Key::C), i.consume_key(m, egui::Key::E))
        });
        if reply {
            pick = Some(Pick::Reply);
        } else if copy && !message.text.is_empty() {
            pick = Some(Pick::Copy);
        } else if edit && message.mine && message.files.is_empty() && !message.text.trim().is_empty() {
            pick = Some(Pick::Edit);
        }
    }
    let outside = !fresh && ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pos| !area.response.rect.contains(pos));
    // the arrow and the list of people only unfold the menu: they are not a pick
    if pick.is_some() || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = None;
    }
    pick
}

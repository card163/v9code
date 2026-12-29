//! One message item: text, tool calls, plans, thinking and their small controls.

use super::*;

/// The round mark in front of a plan step: a filled disc with a check (done), a turning ring
/// (working), a dashed ring (waiting).
fn plan_mark(ui: &mut egui::Ui, status: &str, p: &theme::Palette) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
    let c = r.center();
    let rad = 8.5;
    let arc = |from: f32, to: f32, stroke: egui::Stroke| {
        let n = 12;
        let pts: Vec<egui::Pos2> = (0..=n).map(|i| {
            let a = from + (to - from) * i as f32 / n as f32;
            c + egui::vec2(a.cos(), a.sin()) * (rad - 1.0)
        }).collect();
        ui.painter().add(egui::Shape::line(pts, stroke));
    };
    match status {
        "completed" => {
            ui.painter().circle_filled(c, rad, p.weak);
            let st = egui::Stroke::new(1.6, Color32::WHITE);
            ui.painter().add(egui::Shape::line(vec![c + egui::vec2(-3.5, 0.2), c + egui::vec2(-1.0, 2.8), c + egui::vec2(3.5, -2.6)], st));
        }
        "in_progress" => {
            let t = ui.input(|i| i.time) as f32;
            arc(0.0, std::f32::consts::TAU, egui::Stroke::new(1.5, p.line));
            let start = t * 4.0;
            arc(start, start + std::f32::consts::PI * 1.3, egui::Stroke::new(1.5, p.weak));
            ui.ctx().request_repaint();
        }
        _ => {
            let n = 10;
            let step = std::f32::consts::TAU / n as f32;
            for i in 0..n {
                let a = i as f32 * step;
                arc(a + step * 0.15, a + step * 0.65, egui::Stroke::new(1.3, p.weak));
            }
        }
    }
}

pub(super) fn thinking_row(ui: &mut egui::Ui, p: &theme::Palette) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(FOLD_ICON, 20.0), egui::Sense::hover());
        if ui.is_rect_visible(rect) {
            let phase = ui.input(|i| (i.time % 1.2) as f32) * std::f32::consts::TAU / 1.2;
            for i in 0..3 {
                let wave = 0.5 + 0.5 * (phase - i as f32 * 1.15).sin();
                let pos = rect.center() + egui::vec2((i as f32 - 1.0) * 6.0, 1.5 - 3.0 * wave);
                ui.painter().circle_filled(pos, 1.6 + 0.6 * wave, p.weak.lerp_to_gamma(p.accent, wave));
            }
            ui.ctx().request_repaint_after(Duration::from_millis(32));
        }
        ui.label(RichText::new(tr("Thinking")).color(p.weak));
    });
}

fn tool_row(ui: &mut egui::Ui, t: &crate::model::ToolItem, p: &theme::Palette) {
    let label = t.explanation();
    let show_title = label != t.title && !t.title.is_empty();
    if t.text.is_empty() && !show_title {
        // nothing to unfold: the disc sits where an arrow would
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(FOLD_ICON, 18.0), egui::Sense::hover());
            icons::status_disc(ui, rect.center(), &t.status, p, false, resp.hovered());
            ui.add(egui::Label::new(RichText::new(&label).color(p.weak)).wrap());
        });
        return;
    }
    fold(ui, icons::status_header(RichText::new(label).color(p.weak), &t.status, p).id_salt(&t.id), |ui| {
        egui::Frame::new().fill(p.code).corner_radius(8).inner_margin(Margin::same(8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if show_title {
                ui.label(RichText::new(&t.title).monospace().color(p.weak));
            }
            if !t.text.is_empty() {
                ui.label(RichText::new(&t.text).monospace());
            }
        });
    });
}

const CHANGE_FONT_SIZE: f32 = 14.0;
const CHANGE_ROW_HEIGHT: f32 = 26.0;

/// An outlined pill button of a fixed size: hovering only tints it. egui's own button grows and
/// shrinks its frame under the pointer, which made the rows around it jump.
fn pill_button(ui: &mut egui::Ui, text: &str, p: &theme::Palette) -> egui::Response {
    let font = egui::FontId::proportional(CHANGE_FONT_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.text);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 24.0, CHANGE_ROW_HEIGHT), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.is_pointer_button_down_on() { p.line } else if resp.hovered() { p.bubble } else { p.card };
    ui.painter().rect(rect, CHANGE_ROW_HEIGHT / 2.0, fill, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text);
    resp
}

/// A text-only button of a fixed size: hovering tints a soft pill behind it and changes nothing
/// about its size, so the row it sits in never moves.
fn quiet_button(ui: &mut egui::Ui, text: &str, ink: Color32, p: &theme::Palette) -> egui::Response {
    let font = egui::FontId::proportional(CHANGE_FONT_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, ink);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 16.0, CHANGE_ROW_HEIGHT), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CHANGE_ROW_HEIGHT / 2.0, if resp.is_pointer_button_down_on() { p.line } else { p.bubble });
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    resp
}

/// Width of the arrow / status slot of a folding row: the disc is centred in it, the text starts
/// right after it, so there is about 7pt between the two.
const FOLD_ICON: f32 = 30.0;

/// A folding row of the conversation (tool call, group, thought), its arrow slot `FOLD_ICON` wide
/// so the text of all of them starts at the same place.
pub(super) fn fold<R>(ui: &mut egui::Ui, header: egui::CollapsingHeader, body: impl FnOnce(&mut egui::Ui) -> R) {
    ui.scope(|ui| {
        // the arrow is centred at half the indent and the text starts at the indent
        ui.spacing_mut().indent = FOLD_ICON;
        header.show(ui, body);
    });
}

/// Group related work while keeping the original commands and output expandable.
pub(super) fn tool_group(ui: &mut egui::Ui, tools: &[&crate::model::ToolItem], changes: Option<&[crate::model::FileRow]>, p: &theme::Palette) {
    if let [one] = tools {
        return tool_row(ui, one, p);
    }
    let running = tools.iter().any(|t| matches!(t.status.as_str(), "pending" | "in_progress"));
    let failed = tools.iter().filter(|t| t.status == "failed").count();
    let title = crate::model::tool_summary(tools);
    let totals = changes.map(|fs| fs.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions)));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(&title, 0.0, egui::TextFormat::simple(font.clone(), p.weak));
    if let Some((a, d)) = totals.filter(|(a, d)| a + d > 0) {
        job.append(&format!("+{a}"), 10.0, egui::TextFormat::simple(font.clone(), p.ok));
        job.append(&format!("\u{2212}{d}"), 6.0, egui::TextFormat::simple(font, p.bad));
    }
    // as in the reference: a finished group is just its grey summary and an arrow; a running or
    // failed one swaps the arrow for the status disc
    let header = if running || failed > 0 { icons::status_header(job, if running { "in_progress" } else { "failed" }, p) } else { icons::header(job) };
    fold(ui, header.id_salt(("group", &tools[0].id)).default_open(false), |ui| {
        for t in tools {
            tool_row(ui, t, p);
        }
    });
}

/// "2m 6s", "45s", "1h 3m".
pub(super) fn format_elapsed(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

/// One item of the conversation.
pub(super) fn item_ui(ui: &mut egui::Ui, thread: &str, item: &Item, actions: &mut Vec<Action>, p: &theme::Palette, col: f32, undone: &std::collections::HashSet<String>) {
    match item {
        Item::User(t) => match crate::runtime::attachments::bot_of(t) {
            // written by a bot: on the left with its face and name, as its own words are
            Some((bot, said)) => bot_said(ui, thread, bot, said, p, col),
            None => user_bubble(ui, thread, t, p, col),
        },
        Item::Pics(pics) => {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for data in pics {
                        pic_ui(ui, data, col);
                    }
                });
            });
        }
        Item::Agent(t) => agent_text(ui, thread, t, p, col),
        Item::Thought(_) | Item::Tool(_) | Item::Elapsed(_) => {}
        Item::Permission { req, title, options, answer } => {
            permission_card(ui, thread, req, title, options, answer.as_deref(), actions, p);
        }
        Item::Plan(rows) => plan_card(ui, rows, p),
        Item::Notice(t) => {
            // "ℹ " marks a plain note (already in the user's language); every other notice is a problem
            match t.strip_prefix("ℹ ") {
                Some(note) => ui.label(RichText::new(note).small().color(p.weak)),
                None => ui.label(RichText::new(tr(t)).small().color(p.bad)),
            };
        }
        Item::Changes { checkpoint, files } => changes_card(ui, thread, checkpoint, files, undone.contains(checkpoint), actions, p),
    }
}

/// Keep approval actions separate from the agent-supplied, read-only request.
#[allow(clippy::too_many_arguments)]
fn permission_card(
    ui: &mut egui::Ui,
    thread: &str,
    req: &str,
    title: &str,
    options: &[crate::model::OptionRow],
    answer: Option<&str>,
    actions: &mut Vec<Action>,
    p: &theme::Palette,
) {
    ui.push_id(("permission", thread, req), |ui| {
        let border = if answer.is_some() { p.line } else { p.warn_line };
        egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, border))
            .corner_radius(10)
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr("Permission requested")).size(13.0).strong());
                ui.add_space(4.0);

                egui::Frame::new()
                    .fill(p.code)
                    .corner_radius(6)
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let first_line = title.lines().next().unwrap_or_default();
                        let preview: String = first_line.chars().take(160).collect();
                        if preview == title {
                            ui.add(egui::Label::new(title).wrap().selectable(true));
                        } else {
                            ui.add(egui::Label::new(format!("{preview}…")).wrap().selectable(true));
                            fold(ui, icons::header(tr("Full request")).id_salt("details"), |ui| {
                                ui.add(egui::Label::new(title).wrap().selectable(true));
                            });
                        }
                    });
                ui.add_space(4.0);
                ui.separator();

                if let Some(answer) = answer {
                    ui.label(RichText::new(trf("Answered: {}", &[tr(answer)])).size(13.0).color(p.weak));
                    return;
                }
                let primary = options.iter().position(|option| option.kind == "allow_once");
                ui.horizontal_wrapped(|ui| {
                    for (index, option) in options.iter().enumerate() {
                        let response = if Some(index) == primary {
                            ui.add(egui::Button::new(RichText::new(tr(&option.name)).color(Color32::WHITE)).fill(p.accent))
                        } else {
                            dialog_button(ui, tr(&option.name), true)
                        };
                        if response.clicked() {
                            actions.push(Action::Answer {
                                thread: thread.into(),
                                req: req.into(),
                                option: Some(option.id.clone()),
                                label: option.name.clone(),
                            });
                        }
                    }
                    if dialog_button(ui, tr("Cancel"), true).clicked() {
                        actions.push(Action::Answer {
                            thread: thread.into(),
                            req: req.into(),
                            option: None,
                            label: "Cancelled".into(),
                        });
                    }
                });
            });
    });
}

/// The user's message: a bubble that hugs its text at the right edge. The pictures are shown
/// above it, then a card for each attached file; the "[Image #n]" marks stay in the text but are not drawn.
fn user_bubble(ui: &mut egui::Ui, thread: &str, text: &str, p: &theme::Palette, col: f32) {
    let files = crate::runtime::attachments::files(text);
    let pieces = crate::runtime::attachments::snippets(text);
    let shown = crate::runtime::attachments::strip(text).lines().filter(|l| !l.starts_with("[Image #")).collect::<Vec<_>>().join("\n");
    let t = &shown;
    if t.trim().is_empty() && files.is_empty() && pieces.is_empty() {
        return;
    }
    // a batch of DingTalk messages handed to a bot: the messages, with the rest folded away
    if let Some((title, messages)) = dingtalk_batch(t) {
        return dingtalk_card(ui, thread, t, title, messages, p, col);
    }
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for f in &files {
            if let Some(name)=f.file_name().and_then(|v|v.to_str()) {
                if let Some(secs)=crate::voice_note::seconds(name).filter(|_|crate::voice_note::path(thread,name).as_ref()==Some(f)) {
                    crate::voice_note::bubble(ui,f,secs,p);
                    continue;
                }
            }
            // its type and size, as the agent's files show them; the size is read once
            let size = ui.ctx().data_mut(|d| *d.get_temp_mut_or_insert_with(ui_key(("attached-size", f.clone())), || std::fs::metadata(f).ok().map(|m| m.len())));
            let ext = f.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
            let sub = match size {
                Some(n) if !ext.is_empty() => format!("{ext} · {}", file_size_text(n)),
                Some(n) => file_size_text(n),
                None => ext,
            };
            super::composer::attachment_card(ui, p, f, &sub, None);
        }
        snippet_chips(ui, text, &pieces, p, col);
        if t.trim().is_empty() {
            return;
        }
        // the bubble hugs its text and sits at the right edge; the text is a label, so it can be selected
        ui.scope(|ui| {
            ui.set_max_width((col * 0.82).max(80.0));
            // dark theme: mine on blue in white, as in a chat with a person; the corner at the sender is the small one
            let (fill, ink) = if ui.visuals().dark_mode { (Color32::from_rgb(5, 98, 205), Color32::WHITE) } else { (p.bubble, p.text) };
            egui::Frame::new().fill(fill).corner_radius(egui::CornerRadius { nw: 18, ne: 18, sw: 18, se: 4 }).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                let text = RichText::new(t).color(ink).line_height(Some(21.0));
                ui.add(egui::Label::new(text).halign(egui::Align::Min).selectable(true));
            });
        });
    });
}

/// What a DingTalk batch for a bot holds: the conversation's title and the new messages. The rest of its text (who is who,
/// the open matters, the rules for the bot) is for the bot.
pub(super) fn dingtalk_batch(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("DingTalk conversation \"")?;
    let (title, _) = rest.split_once("\" (chat id ")?;
    let (_, after) = text.split_once("New messages:\n")?;
    let (messages, _) = after.split_once("\n\nOPEN MATTERS")?;
    Some((title, messages))
}

/// A DingTalk batch as a card: the conversation and the new messages, and a link to read all that the bot was sent.
fn dingtalk_card(ui: &mut egui::Ui, thread: &str, full: &str, title: &str, messages: &str, p: &theme::Palette, col: f32) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    full.hash(&mut h);
    let id = ui.make_persistent_id(("dingtalk-batch", thread, h.finish()));
    let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let dark = ui.visuals().dark_mode;
    let (fill, ink) = if dark { (Color32::from_rgb(44, 44, 46), Color32::from_rgb(240, 240, 240)) } else { (p.bubble, p.text) };
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.scope(|ui| {
            ui.set_max_width((col * 0.92).max(120.0));
            egui::Frame::new().fill(fill).corner_radius(egui::CornerRadius { nw: 18, ne: 18, sw: 18, se: 4 }).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("DingTalk")).size(12.0).color(p.accent));
                        ui.add(egui::Label::new(RichText::new(title).size(13.0).bold().color(ink)).truncate());
                    });
                    ui.add_space(2.0);
                    if open {
                        ui.add(egui::Label::new(RichText::new(full).size(13.0).color(p.weak).line_height(Some(20.0))).selectable(true));
                    } else {
                        ui.add(egui::Label::new(RichText::new(messages).color(ink).line_height(Some(21.0))).selectable(true));
                    }
                    ui.add_space(4.0);
                    let link = ui.add(egui::Label::new(RichText::new(if open { tr("Collapse") } else { tr("Read in full") }).size(12.5).color(p.accent)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if link.clicked() {
                        ui.data_mut(|d| d.insert_temp(id, !open));
                    }
                });
            });
        });
    });
}

/// The pieces of code a message holds, as chips (`name:29-31`) at the right edge; a click opens the code under its chip.
fn snippet_chips(ui: &mut egui::Ui, text: &str, pieces: &[crate::runtime::attachments::Snippet], p: &theme::Palette, col: f32) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    for (k, s) in pieces.iter().enumerate() {
        let id = ui.make_persistent_id(("snippet-open", key, k));
        let open = ui.ctx().data_mut(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        let name = std::path::Path::new(&s.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| s.shown.clone());
        if super::composer::snippet_chip(ui, &name, std::path::Path::new(&s.path), &s.lines(), super::composer::ChipLead::Chevron(open), p).clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(id, !open));
        }
        if open {
            ui.scope(|ui| {
                ui.set_max_width((col * 0.82).max(120.0));
                egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.label(RichText::new(format!("{}:{}", s.shown, s.lines())).small().color(p.weak));
                    super::markdown::code_block(ui, &s.lang.to_lowercase(), &s.code, p);
                });
            });
        }
    }
}

/// The agent's text, then the files and pictures it mentions.
/// The bots of the window and the one the conversation on screen belongs to, for the faces of their messages.
#[derive(Clone, Default)]
pub(super) struct BotFaces {
    pub all: Vec<(String, u8)>,
    pub own: Option<String>,
}

/// "**Name**" at the start of a text, then a line break: the name and the rest.
fn bold_name(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.trim_start().strip_prefix("**")?.split_once("**")?;
    let name = name.trim();
    (!name.is_empty() && !name.contains('\n') && rest.starts_with(['\n', ' '])).then(|| (name, rest.trim_start()))
}

/// A bot's words, if they are: the conversation's own bot speaking, or a message put in by a bot
/// (`post_reply`), which starts with its name in bold. Returns the name, the avatar and the text.
fn bot_voice<'a>(ui: &egui::Ui, text: &'a str) -> Option<(String, u8, &'a str)> {
    let faces: BotFaces = ui.ctx().data(|d| d.get_temp(ui_key("bot-faces")))?;
    let face = |name: &str| faces.all.iter().find(|(n, _)| n == name).map(|(_, a)| *a);
    // the name in bold on a line of its own, as `post_reply` puts it; said twice (the bot wrote it too), it is dropped each time
    if let Some((name, mut body)) = bold_name(text) {
        if let Some(a) = face(name) {
            while let Some((again, rest)) = bold_name(body) {
                if again != name {
                    break;
                }
                body = rest;
            }
            return Some((name.to_string(), a, body));
        }
    }
    let own = faces.own?;
    face(&own).map(|a| (own, a, text))
}

/// What a bot put into the conversation as a message: its face and name, and the words in a bubble.
fn bot_said(ui: &mut egui::Ui, thread: &str, bot: &str, said: &str, p: &theme::Palette, col: f32) {
    let faces: Option<BotFaces> = ui.ctx().data(|d| d.get_temp(ui_key("bot-faces")));
    if !faces.is_some_and(|f| f.all.iter().any(|(n, _)| n == bot)) {
        // a bot that is gone: its words, as anyone's
        return user_bubble(ui, thread, said, p, col);
    }
    // what a bot wrote into the conversation: a bubble at the left, with no face and no name
    bot_bubble(ui, |ui| markdown(ui, said), col);
}

/// The other side's words as a bubble at the left: dark grey in the dark theme, the small corner at the sender.
fn bot_bubble(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui), col: f32) {
    let p = theme::pal(ui);
    ui.vertical(|ui| {
        ui.set_max_width((col * 0.9).max(120.0));
        egui::Frame::new()
            .fill(if ui.visuals().dark_mode { Color32::from_rgb(44, 44, 46) } else { p.side })
            .corner_radius(egui::CornerRadius { nw: 18, ne: 18, sw: 4, se: 18 })
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, content);
    });
}

fn agent_text(ui: &mut egui::Ui, thread: &str, text: &str, p: &theme::Palette, col: f32) {
    ui.ctx().data_mut(|d| d.insert_temp(ui_key("cur-thread"), thread.to_string()));
    let Some((_, _, body)) = bot_voice(ui, text) else {
        return agent_body(ui, thread, text, p, col);
    };
    // a bot speaks in a bubble, with no face and no name
    bot_bubble(ui, |ui| agent_body(ui, thread, body, p, (col - 90.0).max(100.0)), col);
}

fn agent_body(ui: &mut egui::Ui, thread: &str, text: &str, p: &theme::Palette, col: f32) {
    markdown(ui, text);
    let root: Option<std::path::PathBuf> = ui.ctx().data_mut(|d| d.get_temp(ui_key(("root", thread.to_string()))));
    let files = artifacts_of(ui.ctx(), text, root.as_deref());
    let images: Vec<_> = files.iter().filter(|a| a.image).collect();
    if images.len() > 1 {
        gallery_ui(ui, thread, &images, p, col);
    } else if let Some(image) = images.first() {
        artifact_ui(ui, thread, image, p, col, false);
    }
    for file in files.iter().filter(|a| !a.image) {
        artifact_ui(ui, thread, file, p, col, false);
    }
}

/// The agent's plan: a card with one row per step.
fn plan_card(ui: &mut egui::Ui, rows: &[crate::model::PlanRow], p: &theme::Palette) {
    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 10.0;
        for r in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                plan_mark(ui, &r.status, p);
                let text = RichText::new(&r.content).size(15.0);
                ui.add(egui::Label::new(match r.status.as_str() {
                    "in_progress" => text.color(p.text),
                    _ => text.color(p.weak),
                }));
            });
        }
    });
}

/// How many changed files the card of a turn lists before "Show more".
const CHANGES_SHOWN: usize = 3;

/// The full height of the action row of a changes card, reserved before placing its icon and text.
fn change_header_size(ui: &egui::Ui) -> egui::Vec2 {
    egui::vec2(ui.available_width(), CHANGE_ROW_HEIGHT)
}

fn change_header_layout() -> egui::Layout {
    egui::Layout::left_to_right(egui::Align::Center)
}

/// What a turn did to the files: one row for a single file, a card with a header and the files
/// otherwise. `gone` is whether the turn was undone.
fn changes_card(ui: &mut egui::Ui, thread: &str, checkpoint: &str, files: &[crate::model::FileRow], gone: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
    if let [f] = files {
        changes_one_file(ui, thread, checkpoint, f, gone, actions, p);
    } else {
        changes_many_files(ui, thread, checkpoint, files, gone, actions, p);
    }
}

/// A turn that changed a single file: one rounded row, clicking it shows the file.
fn changes_one_file(ui: &mut egui::Ui, thread: &str, checkpoint: &str, f: &crate::model::FileRow, gone: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
    let (adds, dels) = (f.additions, f.deletions);
    let row = egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::symmetric(14, 4)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.allocate_ui_with_layout(change_header_size(ui), change_header_layout(), |ui| {
            let (icon, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            icons::paint(ui.painter(), Icon::Diff, icon, p.weak);
            ui.add_space(2.0);
            let name = f.path.rsplit('/').next().unwrap_or(&f.path);
            ui.add(egui::Label::new(RichText::new(name).size(CHANGE_FONT_SIZE).color(if gone { p.weak } else { p.text })).truncate().selectable(false));
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add(egui::Label::new(RichText::new(format!("+{adds}")).size(CHANGE_FONT_SIZE).color(p.ok)).selectable(false));
            ui.add(egui::Label::new(RichText::new(format!("\u{2212}{dels}")).size(CHANGE_FONT_SIZE).color(p.bad)).selectable(false));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if gone {
                    ui.label(RichText::new(tr("Undone")).size(CHANGE_FONT_SIZE).color(p.weak));
                } else if quiet_button(ui, tr("Undo"), p.weak, p).clicked() {
                    actions.push(Action::AskRestore { thread: thread.into(), id: checkpoint.to_string(), label: tr("the start of this turn").into() });
                }
            });
        });
    });
    let resp = ui.interact(row.response.rect, ui.make_persistent_id(("one_file", checkpoint)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    super::file_menu::attach(&resp, &changed_path(ui, thread, &f.path));
    if resp.clicked() {
        actions.push(Action::ShowFile { checkpoint: checkpoint.to_string(), path: f.path.clone() });
    }
}

/// A turn that changed several files: a header (count, +/-, view and undo) over the first few
/// files, and a row to show the rest.
fn changes_many_files(ui: &mut egui::Ui, thread: &str, checkpoint: &str, files: &[crate::model::FileRow], gone: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
    let more_id = ui.make_persistent_id(("changes_more", checkpoint));
    let mut expanded = ui.data_mut(|d| d.get_temp::<bool>(more_id)).unwrap_or(false);
    egui::Frame::new().fill(p.card).stroke(egui::Stroke::new(1.0, p.line)).corner_radius(14).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        changes_header(ui, thread, checkpoint, files, gone, actions, p);
        let shown = if expanded { files.len() } else { files.len().min(CHANGES_SHOWN) };
        for f in &files[..shown] {
            changed_file_row(ui, thread, checkpoint, f, gone, actions, p);
        }
        if files.len() > CHANGES_SHOWN {
            let rule = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 1.0));
            ui.painter().rect_filled(rule, 0.0, p.line);
            let hidden = files.len() - CHANGES_SHOWN;
            let (row, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
            let label = if expanded { tr("Show fewer").to_string() } else { trf("Show {} more files", &[&hidden.to_string()]) };
            let g = ui.painter().layout_no_wrap(label, egui::TextStyle::Body.resolve(ui.style()), p.text);
            let w = g.size().x;
            ui.painter().galley(egui::pos2(row.left() + 14.0, row.center().y - g.size().y / 2.0), g, p.text);
            icons::chevron_icon(ui, if expanded { 1.0 } else { 0.0 }, &resp.clone().with_new_rect(egui::Rect::from_center_size(egui::pos2(row.left() + 14.0 + w + 14.0, row.center().y), egui::vec2(14.0, 14.0))));
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                expanded = !expanded;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(more_id, expanded));
}

/// The header of the card of several files: icon, the count with +/-, and the two actions.
fn changes_header(ui: &mut egui::Ui, thread: &str, checkpoint: &str, files: &[crate::model::FileRow], gone: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
    let (adds, dels) = files.iter().fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    let count = files.len();
    egui::Frame::new().inner_margin(Margin::symmetric(14, 4)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.allocate_ui_with_layout(change_header_size(ui), change_header_layout(), |ui| {
            // one line: the icon as big as the text, then the count and +/-
            let (icon, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            icons::paint(ui.painter(), Icon::Diff, icon, p.weak);
            ui.add_space(2.0);
            ui.label(RichText::new(trf(if count == 1 { "Edited {} file" } else { "Edited {} files" }, &[&count.to_string()])).size(CHANGE_FONT_SIZE));
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(format!("+{adds}")).size(CHANGE_FONT_SIZE).color(p.ok));
            ui.label(RichText::new(format!("\u{2212}{dels}")).size(CHANGE_FONT_SIZE).color(p.bad));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_button(ui, tr("View changes"), p).clicked() {
                    actions.push(Action::ShowChanges(checkpoint.to_string()));
                }
                if gone {
                    ui.label(RichText::new(tr("Undone")).size(CHANGE_FONT_SIZE).color(p.weak));
                } else if quiet_button(ui, &format!("{} \u{21b6}", tr("Undo")), p.text, p).clicked() {
                    actions.push(Action::AskRestore { thread: thread.into(), id: checkpoint.to_string(), label: tr("the start of this turn").into() });
                }
            });
        });
    });
}

/// One changed file under the header: the folder greyed, the name, and -/+ at the right.
/// Where a file named in a turn's changes is on this computer: the project folder with the file's relative path.
pub(super) fn changed_path(ui: &egui::Ui, thread: &str, rel: &str) -> std::path::PathBuf {
    let root: Option<std::path::PathBuf> = ui.ctx().data_mut(|d| d.get_temp(ui_key(("root", thread.to_string()))));
    let rel = std::path::Path::new(rel);
    if rel.is_absolute() { rel.to_path_buf() } else { root.unwrap_or_default().join(rel) }
}

fn changed_file_row(ui: &mut egui::Ui, thread: &str, checkpoint: &str, f: &crate::model::FileRow, gone: bool, actions: &mut Vec<Action>, p: &theme::Palette) {
    let rule = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 1.0));
    ui.painter().rect_filled(rule, 0.0, p.line);
    let row = egui::Frame::new().inner_margin(Margin::symmetric(14, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (dir, name) = f.path.rsplit_once('/').map(|(d, n)| (format!("{d}/"), n)).unwrap_or((String::new(), &f.path));
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add(egui::Label::new(RichText::new(format!("\u{2212}{}", f.deletions)).color(p.bad)).selectable(false));
                ui.add(egui::Label::new(RichText::new(format!("+{}", f.additions)).color(p.ok)).selectable(false));
                // long paths are cut from the left of the folder part, the file name stays
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let mut job = egui::text::LayoutJob::default();
                    job.append(&dir, 0.0, egui::TextFormat::simple(font.clone(), p.weak));
                    job.append(name, 0.0, egui::TextFormat::simple(font, if gone { p.weak } else { p.text }));
                    // a row that is clicked and has a menu: its text is not for selecting
                    ui.add(egui::Label::new(job).truncate().selectable(false));
                });
            });
        });
    });
    let resp = ui.interact(row.response.rect, ui.make_persistent_id(("changed_file", checkpoint, &f.path)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(resp.rect, 0.0, p.text.gamma_multiply(0.05));
    }
    super::file_menu::attach(&resp, &changed_path(ui, thread, &f.path));
    if resp.clicked() {
        actions.push(Action::ShowFile { checkpoint: checkpoint.to_string(), path: f.path.clone() });
    }
}

#[cfg(test)]
mod dingtalk_tests {
    use super::dingtalk_batch;

    #[test]
    fn a_dingtalk_batch_gives_its_title_and_its_messages() {
        let text = "DingTalk conversation \"技术BUG反馈群\" (chat id cid1) needs your attention. I kept following it.\n\nROSTER (who is who):\n- 张三 | role: 后端\n\nEarlier in the conversation (already seen):\n[12-29 09:50:00] 李四: 早\n\nNew messages:\n[12-29 09:55:38] 张鹏飞 (@ me): 可以了\n[12-29 09:56:01] 张鹏飞: 再看下\n\nOPEN MATTERS in this chat:\n(none)\n\nYOUR TASK: ...";
        let (title, messages) = dingtalk_batch(text).unwrap();
        assert_eq!(title, "技术BUG反馈群");
        assert_eq!(messages, "[12-29 09:55:38] 张鹏飞 (@ me): 可以了\n[12-29 09:56:01] 张鹏飞: 再看下");
        // anything else is a message like any other
        assert!(dingtalk_batch("hello").is_none());
        assert!(dingtalk_batch("DingTalk conversation \"x\" (chat id y) without the rest").is_none());
    }
}

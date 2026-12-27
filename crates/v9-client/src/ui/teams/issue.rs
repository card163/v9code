use crate::theme::Tip;
use super::{Draft, Value, json};
use crate::theme;
use eframe::egui::{self, *};

const BUG: &str = "请描述遇到的问题：\n\n\n- 应用版本：\n- 操作系统：\n\n复现步骤：\n\n1. \n2. \n\n预期结果：\n\n实际结果：\n";

fn header_button(ui: &mut Ui, label: &'static str) -> Response {
    let response = ui
        .add_sized([28., 28.], Button::new("").frame(false))
        .tip(label);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let center = response.rect.center();
    let stroke = Stroke::new(1.4, ui.style().interact(&response).text_color());
    let painter = ui.painter();
    match label {
        "关闭" => {
            for y in [-4., 4.] {
                let d = vec2(4., y);
                painter.line_segment([center - d, center + d], stroke);
            }
        }
        "还原" => {
            let rect = Rect::from_center_size(center + vec2(-1., 1.), Vec2::splat(8.));
            painter.rect_stroke(rect, 1., stroke, StrokeKind::Middle);
            let back = rect.translate(vec2(2., -2.));
            painter.add(Shape::line(
                vec![
                    back.left_top() + vec2(0., 2.),
                    back.left_top(),
                    back.right_top(),
                    back.right_bottom(),
                    back.right_bottom() - vec2(2., 0.),
                ],
                stroke,
            ));
        }
        _ => {
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    let corner = center + vec2(x, y) * 5.;
                    painter.add(Shape::line(
                        vec![corner - vec2(3. * x, 0.), corner, corner - vec2(0., 3. * y)],
                        stroke,
                    ));
                }
            }
        }
    }
    #[cfg(test)]
    ui.data_mut(|data| data.insert_temp(Id::unique(label), response.rect));
    response
}

#[derive(Default)]
pub(super) struct Editor {
    full: bool,
    pub(super) preview: bool,
    more: bool,
    started: bool,
    mentioning: bool,
    selected: usize,
}

fn mention(body: &str, end: usize) -> Option<(usize, String)> {
    let prefix: String = body.chars().take(end).collect();
    let (before, q) = prefix.rsplit_once('@')?;
    if q.contains(char::is_whitespace)
        || q.contains(['[', ']'])
        || before.ends_with(|c: char| c.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((before.chars().count(), q.to_lowercase()))
}

pub(super) fn toolbar(ui: &mut Ui, id: Id) -> Option<(String, &'static str)> {
    let mut insert = None;
    for (i, (tip, left, right)) in [
        ("标题", "### ", ""),
        ("粗体", "**", "**"),
        ("斜体", "*", "*"),
        ("引用", "> ", ""),
        ("代码", "`", "`"),
        ("链接", "[", "](https://)"),
        ("列表", "- ", ""),
        ("编号", "1. ", ""),
        ("任务", "- [ ] ", ""),
        ("提及队友", "@", ""),
        ("引用 Issue", "#", ""),
        ("斜杠命令", "/", ""),
        ("撤销", "", ""),
    ]
    .into_iter()
    .enumerate()
    {
        if super::issue_tools::tool(ui, i, tip) {
            if i == 12 {
                ui.memory_mut(|m| m.request_focus(id));
                ui.input_mut(|input| {
                    input.events.push(Event::Key {
                        key: Key::Z,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND,
                    })
                });
            } else {
                insert = Some((left.to_owned(), right));
            }
        }
    }
    insert
}
impl Draft {
    pub(super) fn write_body<'a>(
        &mut self,
        ui: &mut Ui,
        id: Id,
        h: f32,
        insert: Option<(String, &str)>,
        people: impl Iterator<Item = (u64, &'a str)>,
        avatar: impl Fn(&mut Ui, u64),
    ) {
        let ctx = ui.ctx().clone();
        let inserted = insert.is_some();
        if let Some((left, right)) = insert {
            use egui::text::{CCursor, CCursorRange};
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let n = egui::text::CharIndex(self.body.chars().count());
            let range = state
                .cursor
                .char_range()
                .map(|r| r.as_sorted_char_range())
                .unwrap_or(n..n);
            let start = range.start.min(n);
            let end = range.end.min(n);
            self.body.insert_text(right, end);
            self.body.insert_text(&left, start);
            let offset = left.chars().count();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(start + offset),
                CCursor::new(end + offset),
            )));
            state.store(&ctx, id);
            ui.memory_mut(|m| m.request_focus(id));
        }
        self.edit_body(ui, id, h, inserted, people, avatar);
    }
    fn edit_body<'a>(
        &mut self,
        ui: &mut Ui,
        id: Id,
        h: f32,
        inserted: bool,
        people: impl Iterator<Item = (u64, &'a str)>,
        avatar: impl Fn(&mut Ui, u64),
    ) {
        let mut accept = false;
        let ctx = ui.ctx().clone();

        let mut dismiss = false;
        let mut moved = false;
        if self.issue.mentioning && ui.memory(|m| m.has_focus(id)) {
            ui.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    moved = true;
                    self.issue.selected += 1;
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    moved = true;
                    self.issue.selected = self.issue.selected.saturating_sub(1);
                }
                accept = input.consume_key(Modifiers::NONE, Key::Enter);
                dismiss = input.consume_key(Modifiers::NONE, Key::Escape);
            });
        }
        let out = TextEdit::multiline(&mut self.body)
            .id(id)
            .desired_width(f32::INFINITY)
            .min_size(vec2(0., h))
            .frame(Frame::NONE)
            .hint_text("支持 Markdown，可 @ 提及队友")
            .show(ui);
        if out.response.changed() || inserted {
            self.issue.selected = 0;
            self.issue.mentioning = true;
        }
        self.issue.mentioning &= !dismiss
            && (out.response.has_focus()
                || out.response.lost_focus()
                || ui.input(|i| i.pointer.any_released()));
        if self.issue.mentioning {
            self.issue.mentioning = false;
            if let Some(cursor) = out
                .cursor_range
                .or_else(|| out.state.cursor.char_range())
                .filter(|r| r.is_empty())
                .map(|r| r.primary)
            {
                if let Some((start, q)) = mention(&self.body, cursor.index.0) {
                    let list: Vec<_> = people
                        .filter(|(_, name)| name.to_lowercase().contains(&q))
                        .collect();
                    self.issue.selected = self.issue.selected.min(list.len().saturating_sub(1));
                    let mut chosen = if accept {
                        list.get(self.issue.selected).copied()
                    } else {
                        None
                    };
                    let anchor =
                        out.galley_pos + out.galley.pos_from_cursor(cursor).left_bottom().to_vec2();
                    let popup = Popup::new(id.with("members"), ctx.clone(), anchor, ui.layer_id())
                        .open(true)
                        .width(210.)
                        .show(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8., 4.);
                            if list.is_empty() {
                                ui.weak("暂无匹配成员");
                            }
                            ScrollArea::vertical().max_height(190.).show(ui, |ui| {
                                for (idx, &(uid, name)) in list.iter().enumerate() {
                                    let row = ui.horizontal(|ui| {
                                        ui.set_row_height(30.);
                                        avatar(ui, uid);
                                        ui.add_sized(
                                            [ui.available_width(), 30.],
                                            Button::selectable(idx == self.issue.selected, name)
                                                .truncate(),
                                        )
                                    });
                                    let resp = row.inner | row.response.interact(Sense::click());
                                    if resp.clicked() {
                                        chosen = Some((uid, name));
                                    }
                                    if idx == self.issue.selected && moved {
                                        resp.scroll_to_me(None);
                                    }
                                }
                            });
                        });
                    self.issue.mentioning = out.response.has_focus()
                        || popup.is_some_and(|p| {
                            p.response.contains_pointer() && ui.input(|i| i.pointer.any_down())
                        });
                    if let Some((uid, name)) = chosen {
                        let token = format!("@{name}@[{uid}] ");
                        let mut state = out.state;
                        let start = egui::text::CharIndex(start);
                        self.body.delete_char_range(start..cursor.index);
                        self.body.insert_text(&token, start);
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::one(
                                egui::text::CCursor::new(start + token.chars().count()),
                            )));
                        state.store(&ctx, id);
                        out.response.request_focus();
                        self.issue.mentioning = false;
                        ctx.request_repaint();
                    }
                }
            }
        }
    }

    pub(super) fn after_publish(&mut self) {
        if self.issue.more {
            self.title.clear();
            self.body = if self.kind == "Bug" {
                BUG.into()
            } else {
                String::new()
            };
            self.issue.preview = false;
            self.issue.started = false;
        } else {
            *self = Self::default();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dialog<'a>(
        &mut self,
        parent: &Ui,
        main_rect: Rect,
        project: &str,
        people: impl Iterator<Item = (u64, &'a str)>,
        avatar: impl Fn(&mut Ui, u64),
        busy: bool,
        message: &str,
    ) -> Option<Value> {
        let ctx = parent.ctx();
        let screen = ctx.content_rect().size();
        let size = if self.issue.full {
            main_rect.size()
        } else {
            (screen - vec2(32., 32.)).min(vec2(800., 636.))
        };
        let line = Stroke::new(1., theme::pal(parent).line);
        let bg = theme::pal(parent).bg;
        let mut close = false;
        let mut submit = false;
        let frame = Frame::popup(parent.style())
            .fill(bg)
            .inner_margin(0)
            .stroke(if self.issue.full { Stroke::NONE } else { line })
            .corner_radius(if self.issue.full { 0 } else { 14 });
        let id = Id::unique("team_issue");
        let mut area = Modal::default_area(id);
        if self.issue.full {
            area = area
                .constrain_to(main_rect)
                .anchor(Align2::LEFT_TOP, Vec2::ZERO);
        }
        let modal = Modal::new(id)
            .area(area)
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(90))
            .show(ctx, |ui| {
                ui.set_width(size.x);
                ui.spacing_mut().item_spacing.y = 0.;
                ui.horizontal(|ui| {
                    ui.set_height(50.);
                    ui.set_row_height(50.);
                    ui.add_space(20.);
                    ui.label(RichText::new("新建 Issue").strong().size(17.));
                    let width = ui.available_width() - 76. - 2. * ui.spacing().item_spacing.x;
                    if width >= 60. && !project.is_empty() {
                        ui.allocate_ui_with_layout(
                            vec2(width, 28.),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(project).size(13.).color(theme::pal(ui).weak),
                                    )
                                    .truncate(),
                                )
                                .tip(project);
                            },
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(20.);
                        close = header_button(ui, "关闭").clicked();
                        let full = &mut self.issue.full;
                        if header_button(ui, if *full { "还原" } else { "最大化" }).clicked() {
                            *full = !*full;
                        }
                    });
                });
                ui.painter()
                    .hline(ui.max_rect().x_range(), ui.cursor().top(), line);
                let height = (size.y - 114. - 2. * frame.stroke.width).max(80.);
                Frame::NONE.show(ui, |ui| {
                    ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            Frame::new().inner_margin(20).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 8.;
                                let top = ui.cursor().top();
                                ui.horizontal_wrapped(|ui| {
                                    ui.set_row_height(30.);
                                    ui.strong("类型");
                                    ui.add_space(18.);
                                    ui.spacing_mut().item_spacing.x = 0.;
                                    let width = (ui.available_width() / 3.).clamp(70., 94.);
                                    for kind in ["需求", "Bug", "其他"] {
                                        if super::issue_tools::kind_button(
                                            ui,
                                            kind,
                                            self.kind == kind,
                                            width,
                                        ) {
                                            if self.body.is_empty() || self.body == BUG {
                                                self.body = if kind == "Bug" {
                                                    BUG.into()
                                                } else {
                                                    String::new()
                                                };
                                            }
                                            self.kind = kind.into();
                                        }
                                    }
                                });
                                ui.add_space(5.);
                                ui.horizontal(|ui| {
                                    ui.strong("标题");
                                    ui.colored_label(theme::pal(ui).bad, "*");
                                });
                                let title = ui.add(
                                    TextEdit::singleline(&mut self.title)
                                        .desired_width(f32::INFINITY)
                                        .frame(
                                            Frame::new()
                                                .stroke(line)
                                                .corner_radius(6)
                                                .inner_margin(Margin::symmetric(11, 8)),
                                        )
                                        .hint_text("请输入标题")
                                        .char_limit(160),
                                );
                                if !self.issue.started {
                                    title.request_focus();
                                    self.issue.started = true;
                                }
                                ui.add_space(9.);
                                ui.strong("描述");
                                Frame::new().stroke(line).corner_radius(6).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let id = ui.make_persistent_id("issue_body");
                                    let mut insert = None;
                                    Frame::new()
                                        .fill(ui.visuals().faint_bg_color)
                                        .inner_margin(6)
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = vec2(4., 4.);
                                                ui.set_row_height(28.);
                                                ui.spacing_mut().interact_size.y = 28.;
                                                for (preview, text) in
                                                    [(false, "编辑"), (true, "预览")]
                                                {
                                                    let tab = ui.add_sized(
                                                        [48., 28.],
                                                        Button::new(text).frame(false),
                                                    );
                                                    if tab.clicked() {
                                                        self.issue.preview = preview;
                                                    }
                                                    if self.issue.preview == preview {
                                                        ui.painter().hline(
                                                            tab.rect.x_range(),
                                                            tab.rect.bottom() + 3.,
                                                            Stroke::new(2., theme::pal(ui).link),
                                                        );
                                                    }
                                                }
                                                if !self.issue.preview {
                                                    ui.separator();
                                                    insert = toolbar(ui, id);
                                                }
                                            });
                                        });
                                    Frame::new().inner_margin(12).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        // Reserve the lower editor and form margins even when tools wrap.
                                        let h =
                                            (height - (ui.cursor().top() - top) - 53.).max(120.);
                                        if self.issue.preview {
                                            ui.set_min_height(h);
                                            super::super::markdown::markdown(ui, &self.body);
                                        } else {
                                            self.write_body(ui, id, h, insert, people, avatar);
                                        }
                                    });
                                });
                            });
                        });
                });
                ui.horizontal(|ui| {
                    ui.painter().hline(
                        (ui.max_rect().left() + 20.)..=(ui.max_rect().right() - 20.),
                        ui.max_rect().top(),
                        line,
                    );
                    ui.set_height(64.);
                    ui.set_row_height(64.);
                    ui.add_space(20.);
                    ui.checkbox(&mut self.issue.more, "连续创建");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(20.);
                        let valid =
                            !busy && !self.title.trim().is_empty() && self.body.len() <= 32000;
                        let label = if size.x > 500. {
                            "创建   ⌘ ↵"
                        } else {
                            "创建"
                        };
                        let button =
                            Button::new(RichText::new(label).strong().color(Color32::WHITE))
                                .fill(Color32::from_rgb(26, 137, 62))
                                .min_size(vec2(74., 32.));
                        submit = ui.add_enabled(valid, button).clicked()
                            || (valid
                                && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)));
                        close |= ui.add_sized([68., 32.], Button::new("取消")).clicked();

                        let msg = if self.body.len() > 32000 {
                            "描述超过 32000 字节"
                        } else {
                            message
                        };
                        ui.add(Label::new(msg).truncate()).tip(msg);
                    });
                });
            });
        if close || modal.should_close() {
            *self = Self::default();
            return None;
        }
        submit.then(||json!({"op":"publish","project":self.project,"kind":self.kind,"title":self.title,"body":self.body,"source":"","target":""}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_dialog_layout() {
        for width in [390., 1200.] {
            let ctx = Context::default();
            let mut draft = Draft {
                kind: "需求".into(),
                ..Default::default()
            };
            let mut frame = || {
                ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 760.))),
                        ..Default::default()
                    },
                    |ui| {
                        draft.dialog(
                            ui,
                            ui.max_rect(),
                            &"Team/Repo".repeat(15),
                            std::iter::empty(),
                            |_, _| {},
                            false,
                            "",
                        );
                    },
                )
            };
            frame().textures_delta.clear();
            frame().textures_delta.clear();
            let mut output = frame();
            output.textures_delta.clear();
            let rect = |label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        Shape::Text(t) if t.galley.text().trim().starts_with(label) => {
                            Some(Rect::from_min_size(t.pos, t.galley.size()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {width}"))
            };
            let title = rect("新建 Issue");
            let repo = rect("Team/Repo");
            assert!(title.right() < repo.left() && repo.left() - title.right() < 20.);
            assert!((title.center().y - repo.center().y).abs() < 2.);
            let button = |label: &str| {
                ctx.data_mut(|data| data.get_temp::<Rect>(Id::unique(label)).unwrap())
            };
            assert!(repo.right() < button("最大化").left());
            assert!(button("关闭").right() < width);
            assert_eq!(button("最大化").center().y, button("关闭").center().y);
            assert!(rect("其他").bottom() < rect("标题").top());
            assert!(rect("标题").bottom() < rect("描述").top());
            let more = rect("连续创建");
            let cancel = rect("取消");
            let create = rect("创建");
            assert!(more.right() < cancel.left() && cancel.right() < create.left());
            assert!((more.center().y - create.center().y).abs() < 2.);
            assert!(create.right() < width && create.bottom() < 760.);
        }
    }

    #[test]
    fn issue_dialog_mentions() {
        let ctx = Context::default();
        let mut draft = Draft::default();
        let id = Id::unique("mention_test");
        let mut frame = |events, focus| {
            let mut out = ctx.run_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    if focus {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                    draft.edit_body(
                        ui,
                        id,
                        200.,
                        false,
                        [(2, "张三"), (3, "李四")].into_iter(),
                        |ui, _| {
                            ui.label("头像");
                        },
                    );
                },
            );
            out.textures_delta.clear();
            out.shapes.into_iter().find_map(|s| match s.shape {
                Shape::Text(t) if t.galley.text() == "张三" => Some(t.pos + t.galley.size() / 2.),
                _ => None,
            })
        };
        frame(vec![], true);
        frame(vec![Event::Text("请@".into())], false);
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(vec![key(Key::ArrowDown)], false);
        frame(vec![key(Key::Enter)], false);
        frame(vec![Event::Text("@张".into())], false);
        frame(vec![], false);
        let pos = frame(vec![], false).unwrap();
        for pressed in [true, false] {
            frame(
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                false,
            );
        }
        assert_eq!(draft.body, "请@李四@[3] @张三@[2] ");
    }

    #[test]
    fn issue_dialog_resize_preview_and_close() {
        let ctx = Context::default();
        let mut draft = Draft {
            project: 42,
            kind: "需求".into(),
            body: "中文描述".into(),
            ..Default::default()
        };
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 960.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    draft.dialog(
                        ui,
                        Rect::from_min_max(pos2(260., 40.), pos2(1200., 960.)),
                        "Team/Repo",
                        std::iter::empty(),
                        |_, _| {},
                        false,
                        "",
                    );
                },
            );
            output.textures_delta.clear();
            let mut items = output
                .shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            for label in ["最大化", "还原", "关闭"] {
                if let Some(rect) = ctx.data_mut(|data| {
                    let id = Id::unique(label);
                    let rect = data.get_temp::<Rect>(id);
                    data.remove::<Rect>(id);
                    rect
                }) {
                    items.push((label.to_owned(), rect.center()));
                }
            }
            items
        };
        let mut click = |label: &str| {
            frame(vec![]);
            let items = frame(vec![]);
            let pos = items
                .iter()
                .find(|t| t.0 == label)
                .unwrap_or_else(|| panic!("{label}: {items:?}"))
                .1;
            for pressed in [true, false] {
                frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
            frame(vec![]);
            frame(vec![])
        };
        let full = click("最大化");
        assert!(
            full.iter().any(|t| t.0 == "还原" && t.1.x > 1100.),
            "{full:?}"
        );
        assert!(
            full.iter().any(|t| t.0 == "新建 Issue"
                && t.1.x > 280.
                && t.1.x < 380.
                && (t.1.y - 65.).abs() < 2.),
            "{full:?}"
        );
        let normal = click("还原");
        assert!(normal.iter().any(|t| t.0 == "最大化" && t.1.x < 1000.));
        assert!(click("预览").iter().any(|t| t.0.contains("中文描述")));
        click("关闭");
        assert_eq!(draft.project, 0);
    }
}

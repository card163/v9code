use crate::theme::Tip;
use super::{Board, Draft, Value, issue, json, status, theme};
use eframe::egui::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    b: &Board,
    team: u64,
    project: &str,
    p: &(
        u64,
        u64,
        String,
        String,
        String,
        String,
        String,
        String,
        Option<bool>,
    ),
    reply: &mut Draft,
    avatar: impl Fn(&mut Ui, u64) + Copy,
    busy: bool,
    message: &str,
    new: &mut Draft,
    cmd: &mut Option<Value>,
) -> bool {
    let pal = theme::pal(ui);
    let green = Color32::from_rgb(26, 137, 62);
    let ids: Vec<_> = b
        .assignments
        .iter()
        .filter(|a| a.0 == p.1)
        .map(|a| (a.1, a.2))
        .collect();
    let state = status(&ids);
    let author = b.authors.iter().find(|a| a.0 == p.1).map(|a| a.1);
    let comments: Vec<_> = b.comments.iter().filter(|c| c.0 == p.1).collect();
    let mut back = false;
    let sticky = ui.make_persistent_id("compact");
    let compact = ui.data(|d| d.get_temp::<bool>(sticky).unwrap_or(false));
    ui.horizontal_wrapped(|ui| {
        back = ui.link("返回 Issues").clicked();
        Frame::new()
            .fill(if state == 2 { pal.link } else { green })
            .corner_radius(16.)
            .inner_margin(Margin::symmetric(12, 5))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(["Todo", "Active", "Closed"][state])
                        .strong()
                        .color(Color32::WHITE),
                );
            });
        if compact {
            ui.add(Label::new(RichText::new(format!("{} #{}", p.3, p.1)).strong()).truncate())
                .tip(&p.3);
        } else {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(Button::new(RichText::new("新建 Issue").color(Color32::WHITE)).fill(green))
                    .clicked()
                {
                    *new = Draft {
                        project: p.0,
                        kind: "需求".into(),
                        ..Default::default()
                    };
                }
                if ui.button("复制标题").clicked() {
                    ui.ctx().copy_text(format!("{} #{}", p.3, p.1));
                }
            });
        }
    });
    ui.separator();
    let card = || {
        Frame::new()
            .stroke(Stroke::new(1., pal.line))
            .corner_radius(7.)
            .inner_margin(12)
    };
    let sidebar = |ui: &mut Ui, cmd: &mut Option<Value>| {
        ui.spacing_mut().item_spacing.y = 10.;
        ui.strong("负责人");
        if ids.is_empty() {
            ui.weak("暂未分配");
        }
        for &(uid, done) in &ids {
            ui.horizontal_wrapped(|ui| {
                avatar(ui, uid);
                let name = b
                    .members
                    .iter()
                    .find(|m| m.0 == team && m.1 == uid)
                    .map_or("成员", |m| m.2.as_str());
                ui.label(name);
                if done {
                    ui.colored_label(pal.ok, "✓");
                }
            });
        }
        for (label, value) in [("类型", p.2.as_str()), ("项目", project)] {
            ui.separator();
            ui.strong(label);
            ui.label(value);
        }
        ui.separator();
        ui.strong("关联 PR");
        let prs = || b.posts.iter().filter(|r| r.0 == p.0 && r.2 == "PR");
        let linked = |id| b.links.contains(&(p.1, id));
        for r in prs().filter(|r| linked(r.1)) {
            ui.push_id(r.1, |ui| {
                ui.collapsing(format!("#{} {}", r.1, r.3), |ui| {
                    ui.weak(format!("{} → {}", r.5, r.6));
                    ui.label(&r.7);
                    if !r.4.is_empty() {
                        super::super::markdown::markdown(ui, &r.4);
                    }
                    if ui.add_enabled(!busy, Button::new("取消关联")).clicked() {
                        *cmd = Some(json!({"op":"link_pr","post":p.1,"pr":r.1,"add":false}));
                    }
                });
            });
        }
        if prs().next().is_none() {
            ui.weak("请先在「返回 Issues」→「查看 PR」中导入远程 PR 或发起团队 PR，再回到这里关联。");
        } else if prs().any(|r| !linked(r.1)) {
            ui.add_enabled_ui(!busy, |ui| {
                ui.menu_button("＋ 关联 PR", |ui| {
                    super::project_menu(ui, |ui| {
                        for r in prs().filter(|r| !linked(r.1)) {
                            if ui
                                .button(format!("#{} {}", r.1, r.3))
                                .tip(format!("{} → {}", r.5, r.6))
                                .clicked()
                            {
                                *cmd = Some(json!({"op":"link_pr","post":p.1,"pr":r.1,"add":true}));
                                ui.close();
                            }
                        }
                    });
                });
            });
        }
        ui.separator();
        ui.strong("通知");
        let subscribed = b.subscriptions.contains(&p.1);
        if ui
            .add_enabled(
                !busy,
                Button::new(if subscribed { "取消订阅" } else { "订阅" })
                    .min_size(vec2(ui.available_width(), 30.)),
            )
            .clicked()
        {
            *cmd = Some(json!({"op":"subscribe","post":p.1,"enabled":!subscribed}));
        }
        ui.weak(if subscribed {
            "已订阅评论、关联 PR 和待办状态变更。"
        } else {
            "未接收此 Issue 的更新提醒。"
        });
        ui.separator();
        ui.strong("参与者");
        let mut seen = std::collections::HashSet::new();
        ui.horizontal_wrapped(|ui| {
            for id in author
                .into_iter()
                .chain(ids.iter().map(|a| a.0))
                .chain(comments.iter().map(|c| c.1))
            {
                if seen.insert(id) {
                    avatar(ui, id);
                }
            }
        });
    };
    let wide = ui.available_width() >= 780.;
    ui.horizontal_top(|ui| {
        // Keep both scroll bars outside the cards and action buttons.
        ui.spacing_mut().scroll.floating = false;
        let w = ui.available_width() - if wide { 232. } else { 0. };
        ui.vertical(|ui| {
            ui.set_width(w);
            let scroll = ScrollArea::vertical()
                .id_salt("conversation")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 14.;
                    ui.label(
                        RichText::new(format!("{} #{}", p.3, p.1))
                            .size(27.)
                            .strong(),
                    );
                    if !wide {
                        ui.collapsing("负责人、关联 PR 与通知", |ui| sidebar(ui, cmd));
                    }
                    let post =
                        |ui: &mut Ui, user: Option<u64>, name: &str, time: &str, body: &str| {
                            card().show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 8.;
                                Frame::new()
                                    .fill(pal.bubble)
                                    .corner_radius(5.)
                                    .inner_margin(6)
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            if let Some(id) = user {
                                                avatar(ui, id);
                                            }
                                            ui.strong(name);
                                            ui.weak(time);
                                        });
                                    });
                                if body.trim().is_empty() {
                                    ui.weak("暂无描述");
                                } else {
                                    super::super::markdown::markdown(ui, body);
                                }
                            });
                        };
                    post(ui, author, &p.7, "创建了此 Issue", &p.4);
                    ui.heading(format!("评论  {}", comments.len()));
                    for (idx, c) in comments.iter().enumerate() {
                        ui.push_id(idx, |ui| post(ui, Some(c.1), &c.2, &c.4, &c.3));
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let id = ui.make_persistent_id("reply");
                            let mut insert = None;
                            ui.horizontal_wrapped(|ui| {
                                ui.selectable_value(&mut reply.issue.preview, false, "Write");
                                ui.selectable_value(&mut reply.issue.preview, true, "Preview");
                                if !reply.issue.preview {
                                    ui.separator();
                                    insert = issue::toolbar(ui, id);
                                }
                            });
                            ui.separator();
                            if reply.issue.preview {
                                ui.set_min_height(150.);
                                super::super::markdown::markdown(ui, &reply.body);
                            } else {
                                reply.write_body(
                                    ui,
                                    id,
                                    120.,
                                    insert,
                                    b.mention_candidates(team, p.0),
                                    avatar,
                                );
                            }
                        });
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 32.),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                if ui
                                    .add_enabled(
                                        !reply.body.trim().is_empty() && reply.body.len() <= 32000,
                                        Button::new(RichText::new("发表评论").color(Color32::WHITE))
                                            .fill(green),
                                    )
                                    .clicked()
                                {
                                    *cmd = Some(json!({"op":"comment","post":p.1,"body":reply.body}));
                                }
                                if let Some(done) = p.8 {
                                    if ui
                                        .button(if done {
                                            "重新打开我的待办"
                                        } else {
                                            "完成我的待办"
                                        })
                                        .clicked()
                                    {
                                        *cmd = Some(json!({"op":"todo","post":p.1,"done":!done}));
                                    }
                                }
                            },
                        );
                    });
                    if reply.body.len() > 32000 {
                        ui.colored_label(pal.bad, "评论超过 32000 字节");
                    }
                    if !message.is_empty() {
                        ui.weak(message);
                    }
                    ui.add_space(24.);
                });
            let next = scroll.state.clamped_offset().y > 48.;
            if next != compact {
                ui.data_mut(|d| d.insert_temp(sticky, next));
                ui.ctx().request_repaint();
            }
        });
        if wide {
            ui.add_space(8.);
            ui.vertical(|ui| {
                ui.set_width(208.);
                ScrollArea::vertical()
                    .id_salt("metadata")
                    .show(ui, |ui| sidebar(ui, cmd));
            });
        }
    });
    back
}

use crate::theme::Tip;
mod detail;
mod repository;
mod issue;
mod issue_tools;
use super::Project;
use crate::account::{api_error, request, Session};
use crate::{
    icons::{self, Icon},
    theme,
};
use eframe::egui;
use serde_json::{json, Value};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

fn project_menu(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    ui.set_min_width(160.);
    ui.set_max_width(280.);
    ui.spacing_mut().interact_size.y = 30.;
    ui.spacing_mut().item_spacing.y = 4.;
    egui::ScrollArea::vertical().max_height(320.).show(ui, body);
}

fn team_field(ui: &mut egui::Ui, value: &mut String, hint: &str, icon: Icon, reserve: f32) -> egui::Rect {
    let width = (ui.available_width() - reserve - if reserve > 0. { ui.spacing().item_spacing.x } else { 0. }).max(60.);
    let margin = egui::Margin {
        left: 32,
        ..theme::INPUT_MARGIN
    };
    let edit = egui::TextEdit::singleline(value).hint_text(hint).desired_width(f32::INFINITY);
    let field = ui
        .allocate_ui(egui::vec2(width, 0.), |ui| theme::input_with(ui, edit, margin))
        .inner;
    let center = field.rect.left_center() + egui::vec2(17., 0.);
    icons::paint_scaled(ui.painter(), icon, center, ui.visuals().weak_text_color(), 1.);
    field.rect
}

fn team_section(ui: &mut egui::Ui, key: u64, title: &str, count: usize, added: usize, body: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    ui.add_space(5.);
    ui.separator();
    ui.add_space(3.);
    let id = ui.make_persistent_id(("team_section", key, if key == 0 { title } else { "" }));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        state.toggle(ui);
    }
    let icon = if state.is_open() { Icon::ChevronDown } else { Icon::ChevronRight };
    let painter = ui.painter();
    let color = ui.visuals().text_color();
    icons::paint_scaled(painter, icon, rect.left_center() + egui::vec2(9., 0.), color, 0.9);
    let mut right = rect.right_center();
    if added > 0 {
        right.x = painter
            .text(
                right,
                egui::Align2::RIGHT_CENTER,
                format!("+{added}"),
                egui::FontId::proportional(14.),
                egui::Color32::from_rgb(230, 55, 55),
            )
            .left()
            - 6.;
    }
    let digits = painter.layout_no_wrap(count.to_string(), egui::FontId::proportional(12.), ui.visuals().weak_text_color());
    let size = egui::vec2(digits.size().x + 12., 18.);
    let badge = egui::Rect::from_center_size(right - egui::vec2(size.x / 2., 0.), size);
    let mut clip = rect;
    clip.max.x = badge.left() - 5.;
    let start = rect.left_center() + egui::vec2(23., 0.);
    painter
        .with_clip_rect(clip)
        .text(start, egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(16.), color);
    painter.rect_filled(badge, 9., ui.visuals().faint_bg_color);
    painter.galley(badge.center() - digits.size() / 2., digits, color);
    state.show_body_unindented(ui, |ui| {
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 20,
                ..Default::default()
            })
            .show(ui, body);
    });
    response
}

/// A team being changed by its creator: the name, and which of the creator's projects it helps with.
struct Manage {
    team: u64,
    name: String,
    /// The creator's own projects (by id) that the team helps with.
    selected: Vec<String>,
    /// Projects of the team that are none of the creator's own here, and are kept (by id on the platform).
    keep: Vec<u64>,
}

#[derive(Default, serde::Deserialize)]
struct Board {
    me: u64,
    #[serde(default)]
    pictures: std::collections::HashMap<u64, String>,
    /// For the teams of this user: the key (their own project's id) each project of the team was added with.
    #[serde(default)]
    project_keys: std::collections::HashMap<u64, String>,
    #[serde(default)]
    assignments: Vec<(u64, u64, bool)>,
    teams: Vec<(u64, String, u64, Option<String>)>,
    members: Vec<(u64, u64, String, bool)>,
    #[serde(default)]
    project_members: std::collections::HashSet<(u64, u64)>,
    projects: Vec<(u64, u64, String)>,
    #[serde(default)]
    links: std::collections::HashSet<(u64,u64)>,
    #[serde(default)]
    subscriptions: std::collections::HashSet<u64>,
    #[serde(default)]
    comments: Vec<(u64,u64,String,String,String)>,
    #[serde(default)]
    authors: Vec<(u64,u64)>,
    #[allow(clippy::type_complexity)]
    posts: Vec<(u64, u64, String, String, String, String, String, String, Option<bool>)>,
}

impl Board {
    fn mention_candidates(&self, team: u64, project: u64) -> impl Iterator<Item = (u64, &str)> {
        self.members.iter()
            .filter(move |m| m.0 == team && m.3 && m.1 != self.me && self.project_members.contains(&(project, m.1)))
            .map(|m| (m.1, m.2.as_str()))
    }
}

#[derive(Default)]
struct Draft {
    issue: issue::Editor,
    project: u64,
    kind: String,
    title: String,
    body: String,
    source: String,
    target: String,
}

#[derive(Default)]
pub(super) struct Teams {
    pub open: bool,
    token: String,
    board: Board,
    operation: String,
    pending: Option<mpsc::Receiver<(bool, Result<Board, String>)>>,
    dirty: bool,
    retry: Option<Instant>,
    message: String,
    search: String,
    creating: bool,
    manage: Option<Manage>,
    /// The team the creator is asked to confirm the deletion of.
    deleting: Option<u64>,
    name: String,
    selected: Vec<String>,
    invite: String,
    replies: std::collections::HashMap<u64,Draft>,
    sending: Option<u64>,
    draft: Draft,
    current: Option<u64>,
    filters: Filters,
    faces: Faces,
    repository: repository::Lookup,
    gitlab: repository::Settings,
    /// The comments that were there when last looked, so that a new one is told from the rest.
    seen_comments: std::collections::HashSet<String>,
    seen_primed: bool,
    /// Issues that got a comment of somebody else, in which the user takes part, not yet handed on.
    fresh_comments: Vec<u64>,
    /// The address book button under "create team" was pressed.
    book_request: bool,
}

fn load(s: &Session, cmd: Option<&Value>) -> Result<Value, String> {
    let r = request(
        &s.base,
        if cmd.is_some() { "POST" } else { "GET" },
        "/api/teams",
        Some(&s.token),
        cmd,
    )?;
    if r.status == 200 {
        Ok(r.body)
    } else {
        Err(api_error(&r))
    }
}

impl Teams {
    pub(super) fn sync_contact_pictures(&mut self, ctx: &egui::Context, contacts: &[super::direct::Contact]) {
        self.faces.sync(ctx, contacts.iter().filter_map(|c| c.picture.as_ref()));
    }

    pub(super) fn contact_picture(&self, url: &str) -> Option<egui::Image<'static>> {
        let tex = self.faces.textures.get(url)?;
        Some(egui::Image::new((tex.id(), egui::Vec2::splat(38.))))
    }

    pub(super) fn agent_overview(&self) -> serde_json::Value {
        let b = &self.board;
        let name = |u: u64| b.members.iter().find(|m| m.1 == u).map(|m| m.2.clone());
        serde_json::json!({
            "me": b.me,
            "teams": b.teams.iter().map(|t| serde_json::json!({"id": t.0, "name": t.1})).collect::<Vec<_>>(),
            "projects": b.projects.iter().map(|p| serde_json::json!({"id": p.1, "team": p.0, "name": p.2})).collect::<Vec<_>>(),
            "issues": b.posts.iter().rev().take(60).map(|p| serde_json::json!({"id": p.1, "project": p.0, "kind": p.2, "title": p.3, "author": b.authors.iter().find(|a| a.0 == p.1).and_then(|a| name(a.1)), "comments": b.comments.iter().filter(|c| c.0 == p.1).count()})).collect::<Vec<_>>(),
        })
    }
    pub(super) fn agent_issue(&self, id: u64) -> Result<serde_json::Value, String> {
        let b = &self.board;
        let p = b.posts.iter().find(|p| p.1 == id).ok_or("no such issue: see team_overview")?;
        let name = |u: u64| b.members.iter().find(|m| m.1 == u).map(|m| m.2.clone());
        Ok(serde_json::json!({
            "id": p.1, "project": p.0, "kind": p.2, "title": p.3, "body": p.4, "at": p.7,
            "author": b.authors.iter().find(|a| a.0 == id).and_then(|a| name(a.1)),
            "comments": b.comments.iter().filter(|c| c.0 == id).map(|c| serde_json::json!({"author": name(c.1), "at": c.2, "text": c.3})).collect::<Vec<_>>(),
        }))
    }
    /// Posts a comment on an issue as the signed-in user; the server checks that they may.
    pub(super) fn agent_comment(&mut self, session: Option<Session>, id: u64, body: &str) -> Result<serde_json::Value, String> {
        let s = session.ok_or("not signed in")?;
        if !self.board.posts.iter().any(|p| p.1 == id) {
            return Err("no such issue: see team_overview".into());
        }
        let body = body.trim();
        if body.is_empty() || body.chars().count() > 20_000 {
            return Err("\"body\" must have 1 to 20000 characters".into());
        }
        if self.pending.is_some() {
            return Err("the teams are busy: try again in a moment".into());
        }
        self.send(s, Some(serde_json::json!({"op": "comment", "post": id, "body": body})));
        Ok(serde_json::json!({"issue": id, "note": "sent; read it back with read_issue"}))
    }
    /// The people of the user's teams, each once: (id, name, the teams they are in, picture url).
    pub(super) fn people(&self) -> Vec<(u64, String, Vec<String>, Option<String>)> {
        let b = &self.board;
        let mut out: Vec<(u64, String, Vec<String>, Option<String>)> = Vec::new();
        for m in b.members.iter().filter(|m| m.3 && m.1 != b.me) {
            let team = b.teams.iter().find(|t| t.0 == m.0).map(|t| t.1.clone()).unwrap_or_default();
            match out.iter_mut().find(|p| p.0 == m.1) {
                Some(p) => if !team.is_empty() && !p.2.contains(&team) { p.2.push(team) },
                None => out.push((m.1, m.2.clone(), if team.is_empty() { vec![] } else { vec![team] }, b.pictures.get(&m.1).cloned())),
            }
        }
        out
    }
    /// Remembers the comments of the board; those of other people that are new, on an issue the user takes part in
    /// (wrote, is asked to do, or has commented on), are kept for `take_fresh_comments`. The first board only primes.
    fn note_comments(&mut self) {
        let me = self.board.me;
        let involved = |b: &Board, post: u64| {
            b.authors.iter().any(|a| a.0 == post && a.1 == me)
                || b.assignments.iter().any(|a| a.0 == post && a.1 == me)
                || b.comments.iter().any(|c| c.0 == post && c.1 == me)
        };
        let mut fresh = Vec::new();
        for c in &self.board.comments {
            let key = format!("{}|{}|{}|{}", c.0, c.1, c.2, c.3);
            if self.seen_comments.insert(key) && self.seen_primed && c.1 != me && !c.3.trim_start().starts_with("🤖") && involved(&self.board, c.0) && !fresh.contains(&c.0) {
                fresh.push(c.0);
            }
        }
        self.seen_primed = true;
        self.fresh_comments.extend(fresh.into_iter().filter(|p| !self.fresh_comments.contains(p)).collect::<Vec<_>>());
    }
    pub(super) fn take_fresh_comments(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.fresh_comments)
    }
    /// "#id title" of an issue, with its project, for a bot's task.
    pub(super) fn issue_line(&self, post: u64) -> Option<String> {
        let p = self.board.posts.iter().find(|p| p.1 == post)?;
        let project = self.board.projects.iter().find(|x| x.1 == p.0).map(|x| x.2.clone()).unwrap_or_default();
        Some(format!("#{post} \"{}\" (project {project})", p.3))
    }
    /// Leaves a suggested comment in the comment box of an issue, after what the user has begun to write.
    pub(super) fn agent_issue_draft(&mut self, post: u64, text: &str) -> Result<serde_json::Value, String> {
        if !self.board.posts.iter().any(|p| p.1 == post) {
            return Err("no such issue: see team_overview".into());
        }
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 20_000 {
            return Err("\"text\" must have 1 to 20000 characters".into());
        }
        let d = self.replies.entry(post).or_default();
        if !d.body.trim().is_empty() {
            d.body.push_str("\n\n");
        } else {
            d.body.clear();
        }
        d.body.push_str(text);
        Ok(serde_json::json!({"issue": post, "note": "left in the comment box of the issue: the user decides whether to send it"}))
    }
    /// Opens an issue of a team project as the signed-in user; the server checks that they may.
    pub(super) fn agent_publish(&mut self, session: Option<Session>, project: u64, kind: &str, title: &str, body: &str) -> Result<serde_json::Value, String> {
        let s = session.ok_or("not signed in")?;
        if !self.board.projects.iter().any(|p| p.1 == project) {
            return Err("no such project: see team_overview".into());
        }
        if !["需求", "Bug", "其他"].contains(&kind) {
            return Err("\"kind\" is one of 需求, Bug, 其他".into());
        }
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 160 {
            return Err("\"title\" must have 1 to 160 characters".into());
        }
        if body.chars().count() > 20_000 {
            return Err("\"body\" is too long".into());
        }
        if self.pending.is_some() {
            return Err("the teams are busy: try again in a moment".into());
        }
        self.send(s, Some(serde_json::json!({"op": "publish", "project": project, "kind": kind, "title": title, "body": body, "source": "", "target": ""})));
        Ok(serde_json::json!({"note": "sent; find it in team_overview"}))
    }
    /// Marks the signed-in user's to-do of an issue done, or open again.
    pub(super) fn agent_todo(&mut self, session: Option<Session>, id: u64, done: bool) -> Result<serde_json::Value, String> {
        let s = session.ok_or("not signed in")?;
        if !self.board.posts.iter().any(|p| p.1 == id) {
            return Err("no such issue: see team_overview".into());
        }
        if self.pending.is_some() {
            return Err("the teams are busy: try again in a moment".into());
        }
        self.send(s, Some(serde_json::json!({"op": "todo", "post": id, "done": done})));
        Ok(serde_json::json!({"issue": id, "done": done, "note": "sent; the server accepts it only if the issue is assigned to the user"}))
    }
    fn send(&mut self, s: Session, mut cmd: Option<Value>) {
        if let Some(c) = cmd.as_mut() {
            if c["request_id"].is_null() { c["request_id"] = serde_json::json!(uuid::Uuid::new_v4().to_string()); }
        }
        let (tx, rx) = mpsc::channel();
        self.operation = cmd.as_ref().and_then(|v| v["op"].as_str()).unwrap_or_default().into();
        self.pending = Some(rx);
        self.retry = None;
        std::thread::spawn(move || {
            if let Some(c) = &cmd {
                if let Err(e) = load(&s, Some(c)) {
                    let _ = tx.send((false, Err(e)));
                    (s.repaint)();
                    return;
                }
            }
            let result = load(&s, None).and_then(|v| serde_json::from_value(v).map_err(|_| "团队数据格式错误".into()));
            let _ = tx.send((cmd.is_some(), result));
            (s.repaint)();
        });
    }
    pub(super) fn sync(&mut self, ctx: &egui::Context, session: Option<Session>, changed: bool) {
        let token = session.as_ref().map_or("", |s| s.token.as_str());
        if token != self.token {
            *self = Self {
                open: self.open,
                token: token.to_owned(),
                gitlab: std::mem::take(&mut self.gitlab),
                dirty: true,
                ..Default::default()
            };
        }
        let Some(s) = session else { return };
        if self.open {
            self.faces.sync(ctx, self.board.pictures.iter().filter(|(id, _)| **id != self.board.me).map(|(_, url)|url));
        }
        // A push during a request must trigger one more read after that request finishes.
        self.dirty |= changed;
        if let Some(rx) = &self.pending {
            if let Ok((saved, result)) = rx.try_recv() {
                self.pending = None;
                if result.is_err() {
                    self.retry = Some(Instant::now() + Duration::from_secs(15));
                }
                if saved {
                    self.message = "已提交".into();
                    match self.operation.as_str() {
                        "update" => self.manage = None,
                        "delete" => self.deleting = None,
                        "create" => {
                            self.creating = false;
                            self.name.clear();
                            self.selected.clear();
                        }
                        "join" => {
                            self.invite.clear();
                            self.message = "已申请，等待审批".into();
                        }
                        "comment" => { if let Some(id) = self.sending.take() { self.replies.remove(&id); } }
                        "publish" => self.draft.after_publish(),
                        _ => {}
                    }
                }
                match result {
                    Ok(b) => {
                        if !b.projects.iter().any(|p| Some(p.1) == self.current) {
                            self.current = None;
                            self.draft = Draft::default();
                        }
                        self.board = b;
                        self.note_comments();
                        ctx.request_repaint();
                    }
                    Err(e) => self.message = if saved { format!("已提交，刷新失败：{e}") } else { e },
                }
            }
        }
        if self.pending.is_none() && (self.dirty || self.retry.is_some_and(|t| Instant::now() >= t)) {
            self.dirty = false;
            self.send(s, None);
        }
        if let Some(t) = self.retry {
            ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, session: Option<Session>, projects: &[Project], own: &super::account::AvatarTexture, book_open: bool) {
        let Some(s) = session else {
            ui.label("请先登录平台账号以使用团队");
            return;
        };
        let mut cmd = None;
        team_field(ui, &mut self.search, "搜索团队或成员", Icon::Search, 0.);
        ui.add_space(6.);
        let outline = egui::Stroke::new(1., theme::pal(ui).line);
        let create = ui.add_sized([ui.available_width(), 36.], egui::Button::new("").stroke(outline));
        let color = ui.visuals().text_color();
        let title = ui
            .painter()
            .layout_no_wrap("创建团队".into(), egui::TextStyle::Button.resolve(ui.style()), color);
        let center = create.rect.center();
        let start = center - egui::vec2(title.size().x / 2. + 11., 0.);
        icons::paint_scaled(ui.painter(), Icon::Plus, start + egui::vec2(7., 0.), color, 1.);
        ui.painter().galley(start + egui::vec2(22., -title.size().y / 2.), title, color);
        create.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, create.enabled(), "创建团队"));
        if create.clicked() {
            self.creating = !self.creating;
        }
        ui.add_space(6.);
        // the address book: the same kind of button, lit while the book is open
        let book = ui.add_sized([ui.available_width(), 36.], egui::Button::new("").stroke(outline).fill(if book_open { theme::pal(ui).bubble } else { egui::Color32::TRANSPARENT }));
        let book_title = ui.painter().layout_no_wrap(super::tr("Address book").to_string(), egui::TextStyle::Button.resolve(ui.style()), color);
        let book_start = book.rect.center() - egui::vec2(book_title.size().x / 2. + 11., 0.);
        icons::paint_scaled(ui.painter(), Icon::User, book_start + egui::vec2(7., 0.), color, 1.);
        ui.painter().galley(book_start + egui::vec2(22., -book_title.size().y / 2.), book_title, color);
        book.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, book.enabled(), "通讯录"));
        if book.clicked() {
            self.book_request = true;
        }
        if !self.message.is_empty() {
            ui.weak(&self.message);
        }
        let b = &self.board;
        let needle = self.search.trim().to_lowercase();
        let busy = self.pending.is_some();
        let draw = |ui: &mut egui::Ui| {
            ui.set_width(ui.available_width());
            if busy && !self.operation.is_empty() {
                ui.disable();
            }
            if self.creating {
                theme::input(ui, egui::TextEdit::singleline(&mut self.name).hint_text("团队名称"));
                ui.add_space(4.);
                ui.label(egui::RichText::new("可协助的项目").small().weak());
                ui.scope(|ui| {
                    ui.spacing_mut().icon_spacing = 8.;
                    let widgets = &mut ui.visuals_mut().widgets;
                    widgets.inactive.bg_stroke = outline;
                    widgets.hovered.bg_stroke = widgets.hovered.fg_stroke;
                    for p in projects {
                        let mut checked = self.selected.contains(&p.id);
                        if ui.checkbox(&mut checked, &p.name).changed() {
                            self.selected.retain(|id| id != &p.id);
                            if checked {
                                self.selected.push(p.id.clone())
                            }
                        }
                    }
                });
                ui.add_space(4.);
                let confirmed = ui.horizontal(|ui| {
                    let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
                    let size = egui::vec2(width, 34.);
                    if ui.add(egui::Button::new("取消").min_size(size).stroke(outline)).clicked() {
                        self.creating = false;
                    }
                    let confirm = egui::Button::new("确认创建").min_size(size).stroke(outline);
                    ui.add_enabled(!busy && !self.name.trim().is_empty(), confirm).clicked()
                });
                if confirmed.inner {
                    let chosen: Vec<_> = projects
                        .iter()
                        .filter(|p| self.selected.contains(&p.id))
                        .map(|p| (&p.id, &p.name))
                        .collect();
                    cmd = Some(json!({"op":"create","name":self.name,"projects":chosen}));
                }
                ui.separator();
            }
            ui.spacing_mut().item_spacing.y = 7.;
            let count = b.members.iter().filter(|m| !m.3).count();
            team_section(ui, 0, "新的队友", count, count, |ui| {
                ui.horizontal(|ui| {
                    const BUTTON_WIDTH: f32 = 88.;
                    let field = team_field(ui, &mut self.invite, "团队邀请码", Icon::Key, BUTTON_WIDTH);
                    let button = egui::Rect::from_min_size(
                        field.right_top() + egui::vec2(ui.spacing().item_spacing.x, 0.),
                        egui::vec2(BUTTON_WIDTH, field.height()),
                    );
                    ui.add_enabled_ui(!busy && !self.invite.trim().is_empty(), |ui| {
                        let join = egui::Button::new("申请加入").stroke(egui::Stroke::new(1.0, theme::pal(ui).line));
                        if ui.put(button, join).clicked() {
                            cmd = Some(json!({"op":"join","invite":self.invite}))
                        }
                    });
                });
                if count == 0 {
                    ui.weak("暂无待审批申请");
                }
                for (tid, uid, name, _) in b.members.iter().filter(|m| !m.3) {
                    if let Some(t) = b.teams.iter().find(|t| t.0 == *tid) {
                        ui.horizontal(|ui| {
                            self.faces.draw(ui, b, own, *uid);
                            ui.label(format!("{name} · #{uid} → {}", t.1));
                        });
                        ui.horizontal(|ui| {
                            for (accept, label) in [(true, "通过"), (false, "拒绝")] {
                                if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                                    cmd = Some(json!({"op":"review","team":tid,"user":uid,"accept":accept}))
                                }
                            }
                        });
                    }
                }
            });
            let todo = b.posts.iter().filter(|p| p.8 == Some(false)).count();
            team_section(ui, 0, "我的待办", todo, 0, |ui| {
                if todo == 0 {
                    ui.weak("暂无未完成待办");
                }
                for done in [false, true] {
                    for post in b.posts.iter().filter(|p| p.8 == Some(done)) {
                        if let Some(project) = b.projects.iter().find(|p| p.1 == post.0) {
                            let team = b.teams.iter().find(|t| t.0 == project.0).map(|t| t.1.as_str()).unwrap_or("");
                            ui.weak(format!("{team} / {}", project.2));
                        }
                        let mut check = done;
                        if ui
                            .add_enabled(!busy, egui::Checkbox::new(&mut check, format!("#{} {}", post.1, post.3)))
                            .changed()
                        {
                            cmd = Some(json!({"op":"todo","post":post.1,"done":check}))
                        }
                        ui.label(&post.4);
                        ui.separator();
                    }
                }
            });
            for (tid, name, owner, invite) in &b.teams {
                let all = name.to_lowercase().contains(&needle);
                let members: Vec<_> = b.members.iter().filter(|m| m.0 == *tid && m.3).collect();
                if !all && !members.iter().any(|m| m.2.to_lowercase().contains(&needle)) {
                    continue;
                }
                let head = team_section(ui, *tid, name, members.len(), 0, |ui| {
                    if self.deleting == Some(*tid) {
                        ui.colored_label(egui::Color32::from_rgb(230, 55, 55), format!("删除团队「{name}」？项目、Issue、评论和成员关系都会被删除，无法恢复。"));
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!busy, egui::Button::new("确认删除")).clicked() {
                                cmd = Some(json!({"op":"delete","team":tid}));
                            }
                            if ui.button("取消").clicked() {
                                self.deleting = None;
                            }
                        });
                        ui.separator();
                    }
                    let mut cancel_manage = false;
                    if let Some(m) = self.manage.as_mut().filter(|m| m.team == *tid) {
                        theme::input(ui, egui::TextEdit::singleline(&mut m.name).char_limit(80).hint_text("团队名称"));
                        ui.add_space(4.);
                        ui.label(egui::RichText::new("协助项目").small().weak());
                        for p in projects {
                            let mut checked = m.selected.contains(&p.id);
                            if ui.checkbox(&mut checked, &p.name).changed() {
                                m.selected.retain(|id| id != &p.id);
                                if checked {
                                    m.selected.push(p.id.clone());
                                }
                            }
                        }
                        // projects of the team that are none of this computer's (added elsewhere)
                        for (_, pid, pname) in b.projects.iter().filter(|p| p.0 == *tid && !b.project_keys.get(&p.1).is_some_and(|k| projects.iter().any(|l| &l.id == k))) {
                            let mut checked = m.keep.contains(pid);
                            if ui.checkbox(&mut checked, pname).changed() {
                                m.keep.retain(|id| id != pid);
                                if checked {
                                    m.keep.push(*pid);
                                }
                            }
                        }
                        let shared_now: Vec<&(u64, u64, String)> = b.projects.iter().filter(|p| p.0 == *tid).collect();
                        let remove: Vec<u64> = shared_now.iter().filter(|p| match b.project_keys.get(&p.1).filter(|k| projects.iter().any(|l| &l.id == *k)) {
                            Some(key) => !m.selected.contains(key),
                            None => !m.keep.contains(&p.1),
                        }).map(|p| p.1).collect();
                        let add: Vec<(&String, &String)> = projects.iter()
                            .filter(|l| m.selected.contains(&l.id) && !shared_now.iter().any(|p| b.project_keys.get(&p.1) == Some(&l.id)))
                            .map(|l| (&l.id, &l.name)).collect();
                        if !remove.is_empty() {
                            ui.colored_label(egui::Color32::from_rgb(230, 55, 55), "取消的项目会连同它的 Issue 和评论一起删除");
                        }
                        ui.horizontal(|ui| {
                            let save = ui.add_enabled(!busy && !m.name.trim().is_empty(), egui::Button::new("保存"));
                            if save.clicked() {
                                cmd = Some(json!({"op":"update","team":tid,"name":m.name.trim(),"add":add,"remove":remove}));
                            }
                            if ui.button("取消").clicked() {
                                cancel_manage = true;
                            }
                        });
                        ui.separator();
                    }
                    if cancel_manage {
                        self.manage = None;
                    }

                    for (_, uid, n, _) in &members {
                        if !all && !n.to_lowercase().contains(&needle) {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            self.faces.draw(ui, b, own, *uid);
                            ui.label(n).tip(format!("#{uid}"));
                            if uid == owner {
                                ui.weak("创建者");
                                if let Some(code) = invite {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.link("复制邀请码").clicked() {
                                            ui.ctx().copy_text(code.clone());
                                            self.message = "邀请码已复制".into();
                                        }
                                    });
                                }
                            }
                        });
                    }
                    ui.separator();
                    ui.weak("协助项目");
                    if !b.projects.iter().any(|p| p.0 == *tid) {
                        ui.weak("暂无项目");
                    }
                    for (_, pid, project) in b.projects.iter().filter(|p| p.0 == *tid) {
                        let active = self.current == Some(*pid);
                        let fill = if active {
                            ui.visuals().hyperlink_color.gamma_multiply(0.11)
                        } else {
                            ui.visuals().faint_bg_color
                        };
                        egui::Frame::new().fill(fill).corner_radius(8.).inner_margin(7).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let row = ui
                                .add_sized([ui.available_width(), 30.], egui::Button::new("").frame(false))
                                .tip(project);
                            let color = ui.visuals().text_color();
                            icons::paint_scaled(
                                ui.painter(),
                                Icon::Folder,
                                row.rect.left_center() + egui::vec2(11., 0.),
                                color,
                                0.95,
                            );
                            icons::paint_scaled(
                                ui.painter(),
                                Icon::ChevronRight,
                                row.rect.right_center() - egui::vec2(10., 0.),
                                color,
                                0.85,
                            );
                            let clip = row.rect.shrink2(egui::vec2(24., 0.));
                            ui.painter().with_clip_rect(clip).text(
                                clip.left_center(),
                                egui::Align2::LEFT_CENTER,
                                project,
                                egui::FontId::proportional(14.),
                                color,
                            );
                            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, project));
                            if row.clicked() {
                                self.current = Some(*pid);
                                self.filters = Default::default();
                            }
                            ui.horizontal_wrapped(|ui| {
                                const ICON_WIDTH: f32 = 14.;
                                const GAP: f32 = 6.;
                                let font = egui::TextStyle::Button.resolve(ui.style());
                                let actions = [("新建 Issue", "需求"), ("发起 PR", "PR")].map(|(label, kind)| {
                                    let text = ui.painter().layout_no_wrap(label.into(), font.clone(), color);
                                    (label, kind, text)
                                });
                                let widest = actions.iter().map(|(_, _, text)| text.size().x).fold(0., f32::max);
                                let half = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.).floor();
                                let w = if half >= widest + ICON_WIDTH + GAP + 8. { half } else { ui.available_width() };
                                for (label, kind, text) in actions {
                                    let width = ICON_WIDTH + GAP + text.size().x;
                                    let button = ui.add_sized([w, 30.], egui::Button::new("").stroke(outline));
                                    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                                    let left = button.rect.center() - egui::vec2(width / 2., 0.);
                                    let center = left + egui::vec2(ICON_WIDTH / 2., 0.);
                                    let pos = left + egui::vec2(ICON_WIDTH + GAP, -text.size().y / 2.);
                                    ui.painter().galley(pos, text, color);
                                    if kind == "PR" {
                                        icons::paint_scaled(
                                            ui.painter(),
                                            Icon::Branch,
                                            center,
                                            egui::Color32::from_rgb(142, 88, 218),
                                            0.85,
                                        );
                                    } else {
                                        let green = egui::Color32::from_rgb(26, 155, 75);
                                        ui.painter().circle_stroke(center, 6., egui::Stroke::new(1.5, green));
                                        ui.painter().circle_filled(center, 1.5, green);
                                    }
                                    if button.clicked() {
                                        self.current = Some(*pid);
                                        self.filters = Filters {
                                            pr: kind == "PR",
                                            ..Default::default()
                                        };
                                        self.draft = Draft {
                                            project: *pid,
                                            kind: kind.into(),
                                            target: "main".into(),
                                            ..Default::default()
                                        };
                                    }
                                }
                            });
                        });
                    }
                });
                if *owner == b.me {
                    head.context_menu(|ui| {
                        ui.set_width(190.);
                        if ui.button("修改名称与协助项目").clicked() {
                            let selected = projects.iter()
                                .filter(|l| b.projects.iter().any(|p| p.0 == *tid && b.project_keys.get(&p.1) == Some(&l.id)))
                                .map(|l| l.id.clone()).collect();
                            let keep = b.projects.iter()
                                .filter(|p| p.0 == *tid && !b.project_keys.get(&p.1).is_some_and(|k| projects.iter().any(|l| &l.id == k)))
                                .map(|p| p.1).collect();
                            self.manage = Some(Manage { team: *tid, name: name.clone(), selected, keep });
                            self.deleting = None;
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("删除团队…").clicked() {
                            self.deleting = Some(*tid);
                            self.manage = None;
                            ui.close();
                        }
                    });
                }
            }
        };
        egui::ScrollArea::vertical().show(ui, draw);
        if !busy && cmd.is_some() {
            self.send(s, cmd);
        }
    }
}

#[derive(Default)]
struct Faces {
    textures: std::collections::HashMap<String, egui::TextureHandle>,
    pending: Option<mpsc::Receiver<(String, Option<crate::account::Avatar>)>>,
    failed: std::collections::HashMap<String, Instant>,
}

impl Faces {
    fn sync<'a>(&mut self, ctx: &egui::Context, mut urls: impl Iterator<Item=&'a String>) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((url, Some(a))) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(a.size, &a.rgba);
                    self.textures
                        .insert(url, ctx.load_texture("team_avatar", image, egui::TextureOptions::LINEAR));
                }
                Ok((url, None)) => {
                    self.failed.insert(url, Instant::now());
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => {}
            }
            self.pending = None;
        }
        let Some(url) = urls.find(|u| {
            !self.textures.contains_key(*u) && !self.failed.get(*u).is_some_and(|t| t.elapsed() < Duration::from_secs(300))
        }) else {
            return;
        };
        let url = url.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let a = crate::account::teammate_picture(&url);
            let _ = tx.send((url, a));
            ctx.request_repaint();
        });
    }
    fn draw(&self, ui: &mut egui::Ui, b: &Board, own: &super::account::AvatarTexture, id: u64) {
        let tex = if id == b.me {
            own.as_ref().map(|t| &t.1)
        } else {
            b.pictures.get(&id).and_then(|u| self.textures.get(u))
        };
        let (r, response) = ui.allocate_exact_size(egui::Vec2::splat(26.), egui::Sense::hover());
        if let Some(t) = tex {
            egui::Image::new((t.id(), r.size())).corner_radius(13.).paint_at(ui, r);
        } else {
            icons::paint_scaled(ui.painter(), Icon::User, r.center(), ui.visuals().weak_text_color(), 1.);
        }
        if let Some(m) = b.members.iter().find(|m| m.1 == id) {
            response.tip(&m.2);
        }
    }
}

#[derive(Default)]
struct Filters {
    detail: Option<u64>,
    pr: bool,
    query: String,
    status: usize,
    author: String,
    kind: String,
    person: u64,
    oldest: bool,
    compact: bool,
    dismissed: bool,
}

fn status(ids: &[(u64, bool)]) -> usize {
    if ids.is_empty() {
        0
    } else if ids.iter().all(|a| a.1) {
        2
    } else {
        1
    }
}

impl Teams {
    pub(super) fn gitlab_settings(&mut self, ui: &mut egui::Ui, path:&std::path::Path) {
        if self.gitlab.show(ui,path) { self.repository=Default::default(); }
    }
    pub(super) fn load_gitlab(&mut self,path:&std::path::Path) {
        self.gitlab=repository::Settings::load(path);
    }
    pub(super) fn take_book_request(&mut self) -> bool {
        std::mem::take(&mut self.book_request)
    }
    #[cfg(test)]
    pub(super) fn pick_project_for_test(&mut self, id: u64) {
        self.current = Some(id);
    }
    pub(super) fn close_project(&mut self) {
        self.current = None;
    }
    pub(super) fn has_project(&self) -> bool {
        self.current.is_some()
    }
    pub(super) fn panel(&mut self, ui: &mut egui::Ui, projects: &[Project], own: &super::account::AvatarTexture, session: Option<Session>) {
        let b = &self.board;
        let Some((tid, pid, project)) = b.projects.iter().find(|p| Some(p.1) == self.current) else {
            return;
        };
        let pid = *pid;
        let team = b.teams.iter().find(|t| t.0 == *tid).map_or("", |t| t.1.as_str());
        let members: Vec<_> = b.members.iter().filter(|m| m.0 == *tid && m.3).collect();
        let busy = self.pending.is_some();
        let mut cmd = None;
        let f = &mut self.filters;
        let d = &mut self.draft;
        let line = egui::Stroke::new(1., theme::pal(ui).line);
        let green = egui::Color32::from_rgb(26, 137, 62);
        let main_rect = ui.available_rect_before_wrap();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::pal(ui).bg).inner_margin(18))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8., 8.);
                ui.spacing_mut().interact_size.y = 32.;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 32.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui.button("关闭项目").clicked() {
                            self.current = None;
                        }
                        if b.teams.iter().any(|t| t.0 == *tid && t.2 == b.me) {
                            ui.menu_button("项目成员", |ui| {
                                project_menu(ui, |ui| {
                                    for m in &members {
                                        let mut add = b.project_members.contains(&(pid, m.1));
                                        ui.push_id((pid, m.1), |ui| {
                                            if ui.add_enabled(!busy && m.1 != b.me, egui::Checkbox::new(&mut add, &m.2)).changed() {
                                                cmd = Some(json!({"op":"project_member","project":pid,"user":m.1,"add":add}));
                                            }
                                        });
                                    }
                                });
                            });
                        }
                        let path = format!("{team}  /  {project}");
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(&path).strong()).truncate())
                                .tip(path);
                        });
                    },
                );
                ui.separator();
                if let Some(p) = b.posts.iter().find(|p| p.0 == pid && Some(p.1) == f.detail && p.2 != "PR") {
                    let reply = self.replies.entry(p.1).or_default();
                    ui.push_id(("detail",p.1), |ui| {
                        if detail::show(ui,b,*tid,project,p,reply,|ui,id| self.faces.draw(ui,b,own,id),busy,&self.message,d,&mut cmd) {
                            f.detail = None;
                        }
                    });
                    if cmd.as_ref().is_some_and(|c| c["op"] == "comment") {
                        self.sending = Some(p.1);
                        self.message.clear();
                    }
                    return;
                }
                egui::ScrollArea::vertical().id_salt(("project", pid)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 12.;
                    ui.horizontal_wrapped(|ui| {
                        ui.set_row_height(32.);
                        ui.heading(if f.pr { "Pull Requests" } else { "Issues" });
                        if ui.link(if f.pr { "查看 Issues" } else { "查看 PR" }).clicked() {
                            *f = Filters {
                                pr: !f.pr,
                                ..Default::default()
                            };
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if f.pr { "发起团队 PR" } else { "新建 Issue" };
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new(label).color(egui::Color32::WHITE))
                                        .fill(green)
                                        .min_size(egui::vec2(96., 32.)),
                                )
                                .clicked()
                            {
                                *d = Draft {
                                    project: pid,
                                    kind: if f.pr { "PR" } else { "需求" }.into(),
                                    target: "main".into(),
                                    ..Default::default()
                                };
                            }
                        });
                    });
                    if f.pr {
                        team_field(ui, &mut f.query, "搜索 PR 标题、分支或编号", Icon::Search, 0.);
                        self.repository.show(ui, projects, project, pid, b, busy, &mut cmd, &f.query, self.gitlab.active.as_ref());
                    } else {
                        self.repository = Default::default();
                    }
                    if d.project == pid && d.kind == "PR" {
                        egui::Frame::new().stroke(line).corner_radius(8.).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 8.;
                            for (hint, value) in [("源分支", &mut d.source), ("目标分支", &mut d.target), ("标题", &mut d.title)] {
                                ui.strong(hint);
                                theme::input(ui, egui::TextEdit::singleline(value).hint_text(hint).desired_width(f32::INFINITY));
                            }
                            ui.strong("描述");
                            theme::input(ui, egui::TextEdit::multiline(&mut d.body).desired_width(f32::INFINITY).desired_rows(4));
                            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!busy && !d.title.trim().is_empty(), egui::Button::new("提交").min_size(egui::vec2(74., 32.))).clicked() {
                                    cmd = Some(json!({"op":"publish","project":pid,"kind":d.kind,"title":d.title,"body":d.body,"source":d.source,"target":d.target}));
                                }
                                if ui.add_sized([68., 32.], egui::Button::new("取消")).clicked() {
                                    *d = Default::default();
                                }
                            });
                        });
                    }
                    if !f.pr { team_field(ui, &mut f.query, "搜索标题、描述或编号", Icon::Search, 0.); }
                    if !f.dismissed && !f.pr {
                        egui::Frame::new().stroke(line).corner_radius(7.).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical_centered(|ui| {
                                ui.spacing_mut().item_spacing.y = 6.;
                                ui.strong(format!("想为 {project} 贡献代码吗？"));
                                ui.weak("新建 Issue 时可 @ 提及队友，为对方创建待办。");
                                if ui.link("知道了").clicked() {
                                    f.dismissed = true;
                                }
                            });
                        });
                    }
                    let mut assignments = std::collections::HashMap::<u64, Vec<(u64, bool)>>::new();
                    for &(post, user, done) in &b.assignments {
                        assignments.entry(post).or_default().push((user, done));
                    }
                    let mut rows: Vec<_> = b.posts.iter().filter(|p| p.0 == pid && (p.2 == "PR") == f.pr).collect();
                    let mut counts = [0usize; 3];
                    for p in &rows {
                        let state = status(assignments.get(&p.1).map_or(&[], Vec::as_slice));
                        counts[0] += usize::from(state != 2);
                        if state != 0 {
                            counts[state] += 1;
                        }
                    }
                    if f.oldest {
                        rows.reverse();
                    }
                    egui::Frame::new().stroke(line).corner_radius(8.).inner_margin(12).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 8.;
                        let pal = theme::pal(ui);
                        let tabs = |ui: &mut egui::Ui, selected: &mut usize| {
                            for (i, label) in ["Open", "Active", "Closed"].iter().enumerate() {
                                let active = *selected == i;
                                let count = counts[i].to_string();
                                let font = egui::TextStyle::Button.resolve(ui.style());
                                let text = ui.painter().layout_no_wrap(label.to_string(), font.clone(), if active { egui::Color32::WHITE } else { pal.text });
                                let number = ui.painter().layout_no_wrap(count, font, if active { egui::Color32::WHITE } else { pal.text });
                                let badge = (number.size().x + 10.).max(20.);
                                let (rect, response) = ui.allocate_exact_size(egui::vec2(text.size().x + badge + 28., 30.), egui::Sense::click());
                                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, format!("{label} {}", counts[i])));
                                if response.clicked() {
                                    *selected = i;
                                }
                                let paint = ui.painter();
                                if active || response.hovered() || response.has_focus() {
                                    paint.rect_filled(rect, 7., if active { pal.accent } else { pal.bubble });
                                }
                                if active {
                                    paint.hline(rect.x_range(), rect.bottom() + 4., egui::Stroke::new(2., pal.link));
                                }
                                let center = rect.right_center() - egui::vec2(10. + badge / 2., 0.);
                                paint.rect_filled(egui::Rect::from_center_size(center, egui::vec2(badge, 20.)), 8.,
                                    if active { egui::Color32::from_black_alpha(45) } else { pal.bubble });
                                paint.galley(rect.left_center() + egui::vec2(10., -text.size().y / 2.), text, pal.text);
                                paint.galley(center - number.size() / 2., number, pal.text);
                                response.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .tip(["未全部完成或未分配", "有未完成待办", "待办全部完成"][i]);
                            }
                        };
                        let stacked = !f.pr && (ui.available_width() < 800. || f.author.chars().count() > 8);
                        if stacked {
                            ui.horizontal_wrapped(|ui| tabs(ui, &mut f.status));
                        }
                        ui.horizontal(|ui| {
                            if !f.pr && !stacked {
                                tabs(ui, &mut f.status);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true), |ui| {
                                ui.spacing_mut().interact_size.y = 30.;
                                ui.toggle_value(&mut f.compact, "☰  紧凑");
                                ui.separator();
                                ui.visuals_mut().widgets.inactive.bg_stroke = line;
                                ui.visuals_mut().widgets.inactive.weak_bg_fill = pal.bg;
                                if ui.button(if f.oldest { "最早 ↑" } else { "最新 ↓" }).clicked() {
                                    f.oldest = !f.oldest;
                                }
                                if !f.pr {
                                    ui.menu_button(if f.person == 0 { "负责人 ▾" } else { "已选负责人 ▾" }, |ui| project_menu(ui, |ui| {
                                        ui.selectable_value(&mut f.person, 0, "全部队友");
                                        for m in &members {
                                            ui.selectable_value(&mut f.person, m.1, &m.2);
                                        }
                                    }));
                                    ui.menu_button(
                                        if f.kind.is_empty() {
                                            "标签 ▾".to_owned()
                                        } else {
                                            f.kind.clone()
                                        },
                                        |ui| project_menu(ui, |ui| {
                                            for k in ["", "需求", "Bug", "其他"] {
                                                ui.selectable_value(&mut f.kind, k.into(), if k.is_empty() { "全部标签" } else { k });
                                            }
                                        }),
                                    );
                                }
                                ui.menu_button(
                                    if f.author.is_empty() {
                                        "作者 ▾".to_owned()
                                    } else {
                                        f.author.clone()
                                    },
                                    |ui| project_menu(ui, |ui| {
                                        ui.selectable_value(&mut f.author, String::new(), "全部作者");
                                        for name in rows.iter().map(|p| &p.7).collect::<std::collections::BTreeSet<_>>() {
                                            ui.selectable_value(&mut f.author, name.clone(), name);
                                        }
                                    }),
                                );
                            });
                        });
                        let q = f.query.trim().to_lowercase();
                        let mut shown = 0;
                        for p in rows {
                            let ids = assignments.get(&p.1).map_or(&[][..], Vec::as_slice);
                            let state = status(ids);
                            if (if f.status == 0 { state == 2 } else { state != f.status })
                                || (!f.kind.is_empty() && f.kind != p.2)
                                || (!f.author.is_empty() && f.author != p.7)
                                || (f.person != 0 && !ids.iter().any(|a| a.0 == f.person))
                                || (!q.is_empty() && !format!("#{} {} {}", p.1, p.3, p.4).to_lowercase().contains(&q))
                            {
                                continue;
                            }
                            shown += 1;
                            ui.separator();
                            ui.horizontal_top(|ui| {
                                let key = ui.make_persistent_id(("post", pid, p.1));
                                let mut fold = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), key, false);
                                let (arrow, click) = ui.allocate_exact_size(egui::vec2(16., 26.), egui::Sense::click());
                                if click.clicked() {
                                    fold.toggle(ui);
                                }
                                icons::paint(ui.painter(), if fold.is_open() { Icon::ChevronDown } else { Icon::ChevronRight }, arrow, pal.text);
                                let (dot, _) = ui.allocate_exact_size(egui::vec2(18., 26.), egui::Sense::hover());
                                if state == 2 {
                                    ui.painter().text(dot.center(), egui::Align2::CENTER_CENTER, "✓", egui::FontId::proportional(16.), pal.link);
                                } else {
                                    ui.painter().circle_stroke(dot.center(), 7., egui::Stroke::new(1.5, pal.ok));
                                    ui.painter().circle_filled(dot.center(), 3.5, pal.ok);
                                }
                                ui.vertical(|ui| {
                                    ui.set_width((ui.available_width() - 34. * ids.len().min(3) as f32 - if ids.len() > 3 { 40. } else { 0. }).max(80.));
                                    ui.spacing_mut().item_spacing.y = 5.;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.set_row_height(26.);
                                        if ui.add(egui::Label::new(egui::RichText::new(&p.3).size(17.).strong()).sense(egui::Sense::click())).clicked() {
                                            if f.pr { fold.toggle(ui); } else { f.detail = Some(p.1); }
                                        }
                                        let tint = if p.2 == "Bug" { pal.bad } else if ui.visuals().dark_mode {
                                            egui::Color32::from_rgb(188, 161, 250)
                                        } else { egui::Color32::from_rgb(107, 69, 173) };
                                        egui::Frame::new().corner_radius(7.).inner_margin(egui::Margin::symmetric(6, 2))
                                            .fill(tint.gamma_multiply(0.09)).stroke(egui::Stroke::new(1., tint.gamma_multiply(0.65)))
                                            .show(ui, |ui| { ui.label(egui::RichText::new(&p.2).small().color(tint)); });
                                    });
                                    fold.show_body_unindented(ui, |ui| {
                                        if f.pr {
                                            ui.label(format!("{} → {}", p.5, p.6));
                                        }
                                        ui.colored_label(pal.text.gamma_multiply(0.85), &p.4);
                                    });
                                    if !f.compact {
                                        ui.weak(format!("#{}  ·  {}", p.1, p.7));
                                    }
                                });
                                for &(id, _) in ids.iter().take(3) {
                                    self.faces.draw(ui, b, own, id);
                                }
                                if ids.len() > 3 {
                                    ui.weak(format!("+{}", ids.len() - 3));
                                }
                            });
                        }
                        if shown == 0 {
                            ui.vertical_centered(|ui| {
                                ui.add_space(24.);
                                ui.weak("暂无符合条件的记录");
                                ui.add_space(16.);
                            });
                        }
                    });
                });
            });
        if d.project == pid && d.kind != "PR" {
            let people = b.mention_candidates(*tid, pid);
            if let Some(c) = d.dialog(ui, main_rect, &format!("{team}/{project}"), people, |ui, id| self.faces.draw(ui, b, own, id), busy, &self.message) {
                self.message.clear();
                cmd = Some(c);
            }
        }
        if let (Some(s), Some(c)) = (session, cmd) {
            self.send(s, Some(c));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn board_with(comments: serde_json::Value) -> Board {
        serde_json::from_value(json!({
            "me":1,"teams":[[7,"T",1,null]],"projects":[[7,21,"Proj"]],
            "posts":[[21,100,"Bug","Crash","body","","","",null],[21,101,"Bug","Other","body","","","",null]],
            "members":[[7,1,"me",true],[7,2,"you",true]],
            "authors":[[100,1],[101,2]],
            "comments": comments
        })).unwrap()
    }

    #[test]
    fn only_new_comments_of_others_on_issues_the_user_takes_part_in_are_fresh() {
        let mut t = Teams { board: board_with(json!([[100,2,"1","old",""]])), ..Default::default() };
        t.note_comments();
        assert!(t.take_fresh_comments().is_empty(), "the first board only primes");
        // somebody else comments on my issue; my own comment, a bot's, and one on an issue I do not take part in are not fresh
        t.board = board_with(json!([[100,2,"1","old",""],[100,2,"2","new one",""],[100,1,"3","mine",""],[100,2,"4","🤖 Bot: hi",""],[101,2,"5","elsewhere",""]]));
        t.note_comments();
        assert_eq!(t.take_fresh_comments(), [100]);
        t.note_comments();
        assert!(t.take_fresh_comments().is_empty(), "told once");
        assert_eq!(t.issue_line(100).unwrap(), "#100 \"Crash\" (project Proj)");
        // a suggestion goes into the comment box, after what is there
        t.replies.entry(100).or_default().body = "half".into();
        t.agent_issue_draft(100, "Thanks, fixed.").unwrap();
        assert_eq!(t.replies[&100].body, "half\n\nThanks, fixed.");
        assert!(t.agent_issue_draft(9, "x").is_err());
    }

    #[test]
    fn a_bot_helping_with_issue_comments_is_asked_once_and_drafts_or_comments_by_the_users_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("app.json");
        std::fs::write(&path, serde_json::to_vec(&crate::model::State { language: "en".into(), ..Default::default() }).unwrap()).unwrap();
        let mut app = super::super::App::new(egui::Context::default(), path);
        app.state.connections.push(crate::model::Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: String::new(), preset: None });
        app.state.bot.profiles.push(crate::model::Bot { name: "Helper".into(), instructions: "help".into(), ..Default::default() });
        let bot = app.state.bot.profiles[0].id.clone();
        app.teams.board = board_with(json!([[100,2,"2","please look",""]]));
        app.assist_issue(100);
        assert!(app.state.bot_thread(&bot).is_none(), "no helper chosen");
        app.set_issue_bot(Some((bot.clone(), false)));
        app.assist_issue(100);
        let mine = app.state.bot_thread(&bot).unwrap();
        let asked = |app: &super::super::App| app.state.thread(&mine).unwrap().items.iter().rev().find_map(|i| if let crate::model::Item::User(x) = i { Some(x.clone()) } else { None }).unwrap();
        let first = asked(&app);
        assert!(first.contains("read_issue") && first.contains("issue_draft") && first.contains("Do not comment") && first.contains("#100"), "{first}");
        // its draft arrives in the box
        app.run_agent_op(&mine, "issue_draft", &json!({"id": 100, "text": "On it."})).unwrap();
        assert_eq!(app.teams.replies[&100].body, "On it.");
        // asking again while the first task waits does not pile up
        app.assist_issue(100);
        assert_eq!(app.state.thread(&mine).unwrap().items.iter().filter(|i| matches!(i, crate::model::Item::User(_))).count(), 1);
        // on its own
        { let t = app.state.thread_mut(&mine).unwrap(); t.busy = false; t.connecting = false; t.live = true; }
        app.queue.clear();
        app.set_issue_bot(Some((bot, true)));
        app.assist_issue(100);
        assert!(asked(&app).contains("Comment for the user yourself"));
    }
    #[test]
    fn mentions_only_approved_current_project_members() {
        let mut board: Board = serde_json::from_value(json!({
            "me":1,"teams":[],"projects":[[7,21,"A"],[7,22,"B"]],"posts":[],
            "members":[[7,1,"自己",true],[7,2,"甲",true],[7,3,"乙",true],[7,4,"待审核",false],[7,5,"团队成员",true]],
            "project_members":[[21,1],[21,2],[21,4],[22,3]]
        })).unwrap();
        assert_eq!(board.mention_candidates(7,21).collect::<Vec<_>>(), [(2,"甲")]);
        assert_eq!(board.mention_candidates(7,22).collect::<Vec<_>>(), [(3,"乙")]);
        board.project_members.clear();
        assert_eq!(board.mention_candidates(7,21).count(), 0);
    }

    #[test]
    fn team_board_compatible_with_old_and_new_servers() {
        let mut v = json!({"me":1,"teams":[],"members":[],"projects":[],"posts":[]});
        let old: Board = serde_json::from_value(v.clone()).unwrap();
        assert!(old.pictures.is_empty() && old.assignments.is_empty());
        v["pictures"] = json!({"2":"https://example.org/avatar"});
        v["assignments"] = json!([[11, 2, false]]);
        let new: Board = serde_json::from_value(v).unwrap();
        assert_eq!(new.pictures[&2], "https://example.org/avatar");
        assert_eq!(new.assignments, vec![(11, 2, false)]);
    }
    #[test]
    fn team_issue_completion_requires_every_assignee() {
        assert_eq!(status(&[]), 0);
        assert_eq!(status(&[(1, true), (2, false)]), 1);
        assert_eq!(status(&[(1, true), (2, true)]), 2);
    }
}

#[cfg(test)]
#[test]
fn team_project_click_opens_only_its_issues() {
    use egui::{Event, Modifiers, PointerButton};
    let ctx = egui::Context::default();
    let mut teams = Teams::default();
    teams.board.teams.push((1, "Team".into(), 1, None));
    for id in [21, 22] {
        teams.board.projects.push((1, id, format!("Repo{id}")));
        teams.board.posts.push((
            id,
            id,
            "Bug".into(),
            format!("Issue{id}"),
            "Details".into(),
            String::new(),
            String::new(),
            "Jack".into(),
            None,
        ));
    }
    let session = Session {
        base: String::new(),
        token: String::new(),
        device: String::new(),
        repaint: std::sync::Arc::new(|| {}),
    };
    let mut frame = |events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1300., 900.))),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::left("teams")
                    .default_size(320.)
                    .show(ui, |ui| teams.show(ui, Some(session.clone()), &[], &None, false));
                if teams.has_project() {
                    teams.panel(ui, &[], &None, None);
                }
            },
        );
        output.textures_delta.clear();
        output
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    frame(vec![]);
    let first = frame(vec![]);
    let mut click = |items: &[(String, egui::Pos2)], label: &str| {
        let pos = items.iter().find(|t| t.0.starts_with(label)).unwrap_or_else(|| panic!("missing {label}: {items:?}")).1 + egui::vec2(8., 7.);
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), button(true)]);
        frame(vec![button(false)]);
        frame(vec![])
    };
    let result = click(&first, "Repo22");
    assert!(result.iter().any(|t| t.0 == "Issue22" && t.1.x > 320.), "{result:?}");
    assert!(!result.iter().any(|t| t.0 == "Issue21"));
    let expanded = click(&result, "Issue22");
    for label in ["Details", "评论", "返回 Issues"] {
        assert!(expanded.iter().any(|t| t.0.starts_with(label)), "{expanded:?}");
    }
    let list = click(&expanded, "返回 Issues");
    let sorted = click(&list, "最新");
    assert!(sorted.iter().any(|t| t.0.starts_with("最早")));
    let closed = click(&sorted, "Closed");
    assert!(!closed.iter().any(|t| t.0 == "Issue22"));
    let open = click(&closed, "Open");
    assert!(open.iter().any(|t| t.0 == "Issue22"));
}

#[test]
fn project_header_alignment() {
    for width in [400., 1000.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut teams = Teams::default();
        teams.board.me = 1;
        teams.board.teams.push((1, "Team".into(), 1, None));
        teams.board.projects.push((1, 2, "LongProject".repeat(10)));
        teams.current = Some(2);
        for pr in [false, true] {
            teams.filters.pr = pr;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.))),
                    ..Default::default()
                },
                |ui| teams.panel(ui, &[], &None, None),
            );
            output.textures_delta.clear();
            let rect = |label: &str| {
                output.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with(label) =>
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size())),
                    _ => None,
                }).unwrap_or_else(|| panic!("missing {label}"))
            };
            let path = rect("Team");
            let members = rect("项目成员");
            let close = rect("关闭项目");
            assert!(path.right() < members.left() && close.right() < width);
            let heading = rect(if pr { "Pull Requests" } else { "Issues" });
            let link = rect(if pr { "查看 Issues" } else { "查看 PR" });
            let action = rect(if pr { "发起团队 PR" } else { "新建 Issue" });
            assert!(link.right() < action.left() && action.right() < width);
            for (a, b) in [(path, members), (members, close), (heading, link), (link, action)] {
                assert!((a.center().y - b.center().y).abs() <= 1., "{width}: {a:?} {b:?}");
            }
        }
    }
}

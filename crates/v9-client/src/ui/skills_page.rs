//! The Skills page of the settings: the skills of this computer by scope, each switched on or off, and the ways
//! to add one (a folder, a zip, a GitHub link, a new one) and to remove what was added through V9.

use super::*;
use crate::skills::{self, Scope, Skill};

/// What the form under the header is asking for.
#[derive(Default, PartialEq, Clone, Copy)]
pub(super) enum SkillForm {
    #[default]
    None,
    Link,
    Create,
}

/// The page's own state: the list as last read, what is typed, the job running and what it said.
#[derive(Default)]
pub(super) struct SkillsView {
    pub(super) list: Vec<Skill>,
    /// Whether `list` is current; cleared to read the folders again (the window opened, refresh, something added).
    pub(super) loaded: bool,
    pub(super) query: String,
    form: SkillForm,
    link: String,
    new_name: String,
    new_description: String,
    /// The answer of the thread that is adding skills: the names added, or what went wrong.
    job: Option<std::sync::mpsc::Receiver<Result<Vec<String>, String>>>,
    /// What the last job said: whether it worked, and the words.
    notice: Option<(bool, String)>,
    /// The skill whose bin was clicked once: a second click removes it.
    confirm: Option<String>,
    /// The enabled skills the message box can name with `@`, read again every few seconds, for which project.
    pub(super) mention: Vec<Skill>,
    mention_at: Option<(Instant, Option<std::path::PathBuf>, Option<skills::Agent>)>,
}

impl SkillsView {
    /// Reads the folders again the next time the page is drawn.
    pub(super) fn stale(&mut self) {
        self.loaded = false;
    }
}

impl App {
    /// The folder of the project of the thread on screen, which has skills of its own.
    fn skills_project(&self) -> Option<std::path::PathBuf> {
        let thread = self.state.selected.as_ref().and_then(|id| self.state.thread(id))?;
        let project = self.state.project(thread.project.as_ref()?)?;
        Some(std::path::PathBuf::from(&project.path))
    }

    /// Starts adding skills on its own thread, so the window stays alive while a download or a copy runs.
    fn skills_job(&mut self, ctx: &egui::Context, work: impl FnOnce(std::path::PathBuf) -> Result<Vec<String>, String> + Send + 'static) {
        let Some(dest) = skills::added_dir() else {
            self.skills.notice = Some((false, tr("This computer has no home folder.").to_string()));
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work(dest));
            ctx.request_repaint();
        });
        self.skills.job = Some(rx);
        self.skills.notice = None;
    }

    /// Collects what a finished job said.
    fn skills_poll(&mut self) {
        let Some(rx) = &self.skills.job else { return };
        match rx.try_recv() {
            Ok(result) => {
                self.skills.job = None;
                self.skills.loaded = false;
                self.skills.notice = Some(match result {
                    Ok(names) => (true, trf("Added: {}", &[&names.join(", ")])),
                    Err(e) => (false, e),
                });
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.skills.job = None;
                self.skills.notice = Some((false, tr("Adding the skill failed.").to_string()));
            }
        }
    }

    /// The agent a thread talks to (the next new thread, for the start page), as its connection names it.
    /// Only the connection's agent name counts, as in the session itself: a connection with none gets what is for all.
    fn thread_agent(&self, id: &str) -> Option<skills::Agent> {
        let connection = self.target_connection(id)?;
        skills::Agent::of(&self.state.connection(&connection)?.agent)
    }

    /// Reads the skills the message box of thread `id` can name: those switched on and for its agent, with a name that
    /// can follow an `@`.
    pub(super) fn refresh_mention(&mut self, id: &str) {
        let project = self.target_project(id).and_then(|pid| self.state.project(&pid).map(|p| std::path::PathBuf::from(&p.path))).filter(|p| p.is_dir());
        let agent = self.thread_agent(id);
        let fresh = self.skills.mention_at.as_ref().is_some_and(|(at, of, by)| *of == project && *by == agent && at.elapsed() < Duration::from_secs(3));
        if !fresh {
            self.skills.mention = skills::enabled_for(project.as_deref(), agent).into_iter().filter(|s| skills::mentionable(&s.name)).collect();
            self.skills.mention_at = Some((Instant::now(), project, agent));
        }
    }

    /// Says who a skill is for; what its place says is not kept, only a change from it.
    pub(super) fn skill_for(&mut self, skill: &Skill, audience: skills::Audience) {
        self.state.skills_audiences.retain(|(id, _)| *id != skill.id);
        if audience != skill.audience {
            self.state.skills_audiences.push((skill.id.clone(), audience.code().to_string()));
        }
        skills::set_audiences(self.state.skills_audiences.clone());
        self.skills.mention_at = None;
        self.dirty = true;
    }

    /// Switches a skill on or off; the choice is kept, and what is the usual (on, off for Codex's system ones) is not.
    pub(super) fn skill_choose(&mut self, skill: &Skill, on: bool) {
        self.state.skills_choices.retain(|(id, _)| *id != skill.id);
        if on != (skill.scope != Scope::System) {
            self.state.skills_choices.push((skill.id.clone(), on));
        }
        skills::set_choices(self.state.skills_choices.clone());
        self.skills.mention_at = None;
        self.dirty = true;
    }

    pub(super) fn settings_skills(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        self.skills_poll();
        if !self.skills.loaded {
            self.skills.list = skills::scan(self.skills_project().as_deref());
            self.skills.loaded = true;
        }
        if self.skills.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        let busy = self.skills.job.is_some();
        let (mut refresh, mut pick_folder, mut pick_zip) = (false, false, false);

        // search, refresh and Add
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (fill, stroke, radius) = (ui.visuals().extreme_bg_color, theme::input_stroke(ui), ui.visuals().widgets.inactive.corner_radius);
            let side = 30.0 + 8.0 + 72.0 + 8.0;
            egui::Frame::new().fill(fill).stroke(stroke).corner_radius(radius).inner_margin(Margin { left: 12, right: 8, top: 0, bottom: 0 }).show(ui, |ui| {
                ui.set_width((ui.available_width() - side - 20.0).max(80.0));
                ui.set_height(32.0);
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    icons::paint(ui.painter(), Icon::Search, r, p.weak);
                    ui.add(egui::TextEdit::singleline(&mut self.skills.query).hint_text(tr("Search skills")).frame(egui::Frame::new()).margin(Margin::ZERO).desired_width(f32::INFINITY));
                });
            });
            refresh = icons::button(ui, Icon::Refresh, tr("Refresh"), false, p).clicked();
            let add = ui.add_enabled(!busy, egui::Button::new(RichText::new(format!("{}  \u{2304}", tr("Add"))).color(egui::Color32::WHITE).strong()).fill(p.accent).corner_radius(16).min_size(egui::vec2(72.0, 32.0)));
            egui::Popup::menu(&add).align(egui::RectAlign::BOTTOM_END).show(|ui| {
                theme::menu_look(ui);
                ui.set_width(230.0);
                if menu_row(ui, Icon::FolderPlus, tr("From a folder…"), p) {
                    pick_folder = true;
                    ui.close();
                }
                if menu_row(ui, Icon::FilePlus, tr("From a .zip file…"), p) {
                    pick_zip = true;
                    ui.close();
                }
                if menu_row(ui, Icon::Link, tr("From a GitHub link…"), p) {
                    self.skills.form = SkillForm::Link;
                    ui.close();
                }
                if menu_row(ui, Icon::Plus, tr("New skill…"), p) {
                    self.skills.form = SkillForm::Create;
                    ui.close();
                }
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(tr("Skills are instructions for kinds of task. An agent loads an enabled skill when a task matches it. Changes apply to conversations started or reconnected afterwards.")).color(p.weak)).wrap());
        });
        ui.add_space(4.0);
        if let Some(dir) = skills::added_dir() {
            if ui.add(egui::Link::new(RichText::new(format!("{} \u{2197}", tr("Manage"))).color(p.link))).tip(tr("Open the folder of the skills added through V9")).clicked() {
                let _ = std::fs::create_dir_all(&dir);
                crate::code::open_external(&dir, true);
            }
        }
        ui.add_space(8.0);

        if refresh {
            self.skills.loaded = false;
        }
        if pick_folder {
            if let Some(src) = rfd::FileDialog::new().set_title(tr("Choose a skill folder")).pick_folder() {
                self.skills_job(ui.ctx(), move |dest| skills::install_dir(&src, &dest));
            }
        }
        if pick_zip {
            if let Some(file) = rfd::FileDialog::new().set_title(tr("Choose a skill .zip file")).add_filter("zip", &["zip"]).pick_file() {
                self.skills_job(ui.ctx(), move |dest| skills::install_zip_file(&file, &dest));
            }
        }

        self.skills_forms(ui, p, busy);
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr("Adding…")).color(p.weak));
            });
            ui.add_space(6.0);
        }
        if let Some((ok, text)) = self.skills.notice.clone() {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(text).color(if ok { p.ok } else { p.bad })).wrap());
            });
            ui.add_space(8.0);
        }
        self.skills_lists(ui, p);
    }

    /// The small forms the Add menu opens: a link to fetch, or the name of a new skill.
    fn skills_forms(&mut self, ui: &mut egui::Ui, p: &theme::Palette, busy: bool) {
        let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
            theme::input(ui, egui::TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)))
        };
        match self.skills.form {
            SkillForm::None => return,
            SkillForm::Link => {
                let mut go = false;
                egui::Frame::new().fill(p.side).corner_radius(12).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(tr("Link of a GitHub repository (or of a folder in it), or of a .zip file")).color(p.weak));
                    ui.add_space(6.0);
                    let r = field(ui, &mut self.skills.link, "https://github.com/owner/repo");
                    go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        go |= primary_button(ui, tr("Add"), !busy && !self.skills.link.trim().is_empty(), p);
                        if dialog_button(ui, tr("Cancel"), true).clicked() {
                            self.skills.form = SkillForm::None;
                        }
                    });
                });
                if go && !busy && !self.skills.link.trim().is_empty() {
                    let link = self.skills.link.trim().to_string();
                    self.skills.form = SkillForm::None;
                    self.skills.link.clear();
                    self.skills_job(ui.ctx(), move |dest| skills::install_link(&link, &dest));
                }
            }
            SkillForm::Create => {
                let mut go = false;
                egui::Frame::new().fill(p.side).corner_radius(12).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(tr("Name")).color(p.weak));
                    ui.add_space(4.0);
                    field(ui, &mut self.skills.new_name, "my-skill");
                    ui.add_space(8.0);
                    ui.label(RichText::new(tr("When should an agent use it?")).color(p.weak));
                    ui.add_space(4.0);
                    let r = field(ui, &mut self.skills.new_description, tr("Use when the user asks for …"));
                    go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        go |= primary_button(ui, tr("Create"), !self.skills.new_name.trim().is_empty(), p);
                        if dialog_button(ui, tr("Cancel"), true).clicked() {
                            self.skills.form = SkillForm::None;
                        }
                    });
                });
                if go && !self.skills.new_name.trim().is_empty() {
                    let made = skills::added_dir().ok_or_else(|| tr("This computer has no home folder.").to_string()).and_then(|dest| skills::create(&dest, &self.skills.new_name, &self.skills.new_description));
                    match made {
                        Ok(skill) => {
                            self.skills.form = SkillForm::None;
                            self.skills.new_name.clear();
                            self.skills.new_description.clear();
                            self.skills.loaded = false;
                            self.skills.notice = Some((true, trf("Created {}. Fill in its SKILL.md.", &[&skill.name])));
                            // Return to the workspace to show the new file.
                            file_menu::request(ui.ctx(), file_menu::FileCmd::OpenSide(skill.dir.join("SKILL.md")));
                            self.settings_open = false;
                        }
                        Err(e) => self.skills.notice = Some((false, e)),
                    }
                }
            }
        }
        ui.add_space(10.0);
    }

    /// The skills by scope, with a switch each.
    fn skills_lists(&mut self, ui: &mut egui::Ui, p: &theme::Palette) {
        let query = self.skills.query.trim().to_lowercase();
        let shown: Vec<Skill> = self.skills.list.iter().filter(|s| query.is_empty() || s.name.to_lowercase().contains(&query) || s.description.to_lowercase().contains(&query)).cloned().collect();
        if shown.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(if self.skills.list.is_empty() { tr("No skills yet. Add one with the Add button.") } else { tr("No skill matches.") }).color(p.weak));
            });
            return;
        }
        let (mut toggle, mut remove): (Option<(Skill, bool)>, Option<Skill>) = (None, None);
        let mut audience: Option<(Skill, skills::Audience)> = None;
        for scope in [Scope::Project, Scope::Added, Scope::Personal, Scope::System] {
            let group: Vec<&Skill> = shown.iter().filter(|s| s.scope == scope).collect();
            if group.is_empty() {
                continue;
            }
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{}  {}", scope_title(scope), group.len())).size(13.0).strong().color(p.weak));
            ui.add_space(4.0);
            for skill in group {
                let on = skills::is_enabled(skill);
                let confirming = self.skills.confirm.as_deref() == Some(skill.id.as_str());
                let row = skill_row(ui, p, skill, on, confirming);
                if let Some(now) = row.switched {
                    toggle = Some((skill.clone(), now));
                }
                if let Some(now) = row.audience {
                    audience = Some((skill.clone(), now));
                }
                if row.bin {
                    if confirming {
                        remove = Some(skill.clone());
                    } else {
                        self.skills.confirm = Some(skill.id.clone());
                    }
                } else if confirming && ui.input(|i| i.pointer.any_click()) && !row.over_bin {
                    self.skills.confirm = None;
                }
            }
        }
        if let Some((skill, on)) = toggle {
            self.skill_choose(&skill, on);
        }
        if let Some((skill, who)) = audience {
            self.skill_for(&skill, who);
        }
        if let Some(skill) = remove {
            self.skills.confirm = None;
            let gone = skills::added_dir().ok_or_else(|| tr("This computer has no home folder.").to_string()).and_then(|dest| skills::remove(&skill, &dest));
            self.skills.loaded = false;
            self.skills.notice = Some(match gone {
                Ok(()) => (true, trf("Removed {}", &[&skill.name])),
                Err(e) => (false, e),
            });
        }
    }
}

/// How a row says who a skill is for.
fn audience_label(audience: skills::Audience) -> &'static str {
    match audience {
        skills::Audience::All => tr("All agents"),
        skills::Audience::Claude => "Claude",
        skills::Audience::Codex => "Codex",
    }
}

fn scope_title(scope: Scope) -> &'static str {
    match scope {
        Scope::Project => tr("Project"),
        Scope::Added => tr("Added in V9"),
        Scope::Personal => tr("Personal"),
        Scope::System => tr("System"),
    }
}

/// What the user did on a row.
struct RowResult {
    /// The switch was clicked: the new state.
    switched: Option<bool>,
    /// The bin was clicked.
    bin: bool,
    over_bin: bool,
    /// Who the skill was said to be for, from the menu of the label.
    audience: Option<skills::Audience>,
}

/// One skill: its tile, name and description, a bin when V9 added it, and the switch.
fn skill_row(ui: &mut egui::Ui, p: &theme::Palette, skill: &Skill, on: bool, confirming: bool) -> RowResult {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 58.0), egui::Sense::hover());
    let resp = resp.tip(skill.dir.display().to_string());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 10.0, p.bubble.gamma_multiply(0.6));
    }
    let tile = egui::Rect::from_center_size(rect.left_center() + egui::vec2(26.0, 0.0), egui::vec2(38.0, 38.0));
    ui.painter().rect_filled(tile, 10.0, p.bubble);
    icons::paint(ui.painter(), Icon::Sparkle, egui::Rect::from_center_size(tile.center(), egui::vec2(18.0, 18.0)), if on { p.accent } else { p.weak });
    // controls at the right: the switch, and the bin before it
    let switch = egui::Rect::from_center_size(rect.right_center() - egui::vec2(34.0, 0.0), egui::vec2(38.0, 22.0));
    let bin = egui::Rect::from_center_size(switch.left_center() - egui::vec2(26.0, 0.0), egui::vec2(26.0, 26.0));
    let can_remove = skill.scope == Scope::Added;
    // who it is for: a label before the controls, which opens a menu
    let who = skills::audience_of(skill);
    let who_text = audience_label(who);
    let who_galley = ui.painter().layout_no_wrap(who_text.to_string(), egui::FontId::proportional(12.5), p.weak);
    let who_w = who_galley.size().x + 22.0;
    let who_right = if can_remove { bin.left() } else { switch.left() } - 8.0;
    let who_rect = egui::Rect::from_min_size(egui::pos2(who_right - who_w, rect.center().y - 12.0), egui::vec2(who_w, 24.0));
    let text_right = who_rect.left() - 12.0;
    let (left, width) = (tile.right() + 12.0, (text_right - tile.right() - 12.0).max(0.0));
    let ink = if on { p.text } else { p.weak };
    // one line each, cut with an ellipsis where the controls begin
    let one_line = |ui: &egui::Ui, y: f32, text: &str, size: f32, color: egui::Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(egui::pos2(left, y - galley.size().y / 2.0), galley, color);
    };
    one_line(ui, rect.top() + 18.0, &skill.name, 14.5, ink);
    let (line, color) = if confirming { (tr("Click the bin again to remove it for good."), p.bad) } else { (skill.description.as_str(), p.weak) };
    one_line(ui, rect.top() + 39.0, line, 13.0, color);

    let mut out = RowResult { switched: None, bin: false, over_bin: false, audience: None };
    let who_resp = ui.interact(who_rect, ui.make_persistent_id(("skill_for", &skill.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Which agents get this skill"));
    ui.painter().rect_filled(who_rect, 12.0, if who_resp.hovered() { p.line } else { p.bubble });
    ui.painter().galley(who_rect.center() - who_galley.size() / 2.0, who_galley, p.weak);
    egui::Popup::menu(&who_resp).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        theme::menu_look(ui);
        ui.set_width(200.0);
        for option in [skills::Audience::All, skills::Audience::Claude, skills::Audience::Codex] {
            if menu_choice(ui, audience_label(option), option == who, p) {
                out.audience = Some(option);
                ui.close();
            }
        }
    });
    if can_remove {
        let r = ui.interact(bin, ui.make_persistent_id(("skill_bin", &skill.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).tip(tr("Remove"));
        out.over_bin = r.hovered();
        if r.hovered() || confirming {
            ui.painter().rect_filled(bin, 7.0, p.line);
        }
        icons::paint(ui.painter(), Icon::Trash, egui::Rect::from_center_size(bin.center(), egui::vec2(16.0, 16.0)), if confirming { p.bad } else { p.weak });
        out.bin = r.clicked();
    }
    let sw = ui.interact(switch, ui.make_persistent_id(("skill_switch", &skill.id)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.painter().rect_filled(switch, 11.0, if on { p.accent } else { p.line });
    let knob = if on { switch.right_center() - egui::vec2(11.0, 0.0) } else { switch.left_center() + egui::vec2(11.0, 0.0) };
    ui.painter().circle_filled(knob, 8.5, egui::Color32::WHITE);
    if sw.clicked() {
        out.switched = Some(!on);
    }
    out
}

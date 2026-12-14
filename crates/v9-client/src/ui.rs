//! The egui front end. Drawing code only collects [`Action`]s; they are applied after the
//! frame so state is never mutated while it is being iterated.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Key, Margin, Modifiers, RichText};

use crate::model::{new_id, Connection, Event, Item, Project, State};
use crate::runtime::{Backend, Cmd, Out};
use crate::store;

// ---------------------------------------------------------------- markdown-lite

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(u8, String),
    Code(String),
    Bullet(String),
    Para(String),
}

/// Splits agent text into the few block kinds the client renders. Inline markup is left
/// as written.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(para.join("\n")));
            para.clear();
        }
    };
    for line in text.lines() {
        if let Some(buf) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                out.push(Block::Code(buf.join("\n")));
                code = None;
            } else {
                buf.push(line);
            }
            continue;
        }
        let t = line.trim_start();
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            code = Some(Vec::new());
        } else if let Some(h) = heading(t) {
            flush(&mut para, &mut out);
            out.push(h);
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            flush(&mut para, &mut out);
            out.push(Block::Bullet(b.to_string()));
        } else if t.is_empty() {
            flush(&mut para, &mut out);
        } else {
            para.push(line);
        }
    }
    // an unterminated fence is still code: the reply may be mid-stream
    if let Some(buf) = code {
        out.push(Block::Code(buf.join("\n")));
    }
    flush(&mut para, &mut out);
    out
}

fn heading(line: &str) -> Option<Block> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let rest = line[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then(|| Block::Heading(level as u8, rest.trim().to_string()))
}

fn markdown(ui: &mut egui::Ui, text: &str) {
    for block in blocks(text) {
        match block {
            Block::Heading(level, t) => {
                let size = 20.0 - f32::from(level.min(4)) * 1.5;
                ui.label(RichText::new(t).strong().size(size));
            }
            Block::Code(c) => {
                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .corner_radius(6)
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(c).monospace());
                    });
            }
            Block::Bullet(t) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("•");
                    ui.label(t);
                });
            }
            Block::Para(t) => {
                ui.label(t);
            }
        }
    }
}

// ---------------------------------------------------------------- app

enum Action {
    NewThread,
    Select(String),
    Send(String),
    Stop(String),
    Answer { thread: String, req: String, option: Option<String>, label: String },
    DeleteThread(String),
}

#[derive(Default)]
struct Draft {
    text: String,
    new_connection: Option<String>,
    new_project: Option<String>,
}

pub struct App {
    state: State,
    backend: Backend,
    path: PathBuf,
    draft: Draft,
    settings_open: bool,
    probes: std::collections::HashMap<String, String>,
    add_connection: Connection,
    add_project: Project,
    dirty: bool,
    last_save: Instant,
    scroll_down: bool,
}

impl App {
    pub fn new(ctx: egui::Context, path: PathBuf) -> App {
        let repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let state = store::load(&path);
        App {
            settings_open: state.connections.is_empty(),
            state,
            backend: Backend::start(repaint),
            path,
            draft: Draft::default(),
            probes: Default::default(),
            add_connection: Connection::default(),
            add_project: Project::default(),
            dirty: false,
            last_save: Instant::now(),
            scroll_down: false,
        }
    }

    fn drain(&mut self) {
        while let Ok(out) = self.backend.out.try_recv() {
            self.dirty = true;
            self.scroll_down = true;
            match out {
                Out::Event(e) => self.state.apply(e),
                Out::Probe { connection, result } => {
                    self.probes.insert(connection, result.map(|r| format!("Connected: {r}")).unwrap_or_else(|e| format!("Failed: {e}")));
                }
            }
        }
    }

    fn save_soon(&mut self, force: bool) {
        if self.dirty && (force || self.last_save.elapsed() > Duration::from_secs(1)) {
            if let Err(e) = store::save(&self.path, &self.state) {
                eprintln!("cannot save {}: {e}", self.path.display());
            }
            self.dirty = false;
            self.last_save = Instant::now();
        }
    }

    fn connection_for_new(&self) -> Option<String> {
        self.draft
            .new_connection
            .clone()
            .filter(|c| self.state.connection(c).is_some())
            .or_else(|| self.state.connections.first().map(|c| c.id.clone()))
    }

    fn apply(&mut self, action: Action) {
        self.dirty = true;
        match action {
            Action::NewThread => {
                if let Some(c) = self.connection_for_new() {
                    let p = self.draft.new_project.clone().filter(|p| self.state.project(p).is_some());
                    self.state.new_thread(&c, p.as_deref());
                    self.draft.text.clear();
                }
            }
            Action::Select(id) => self.state.selected = Some(id),
            Action::DeleteThread(id) => {
                self.backend.send(Cmd::Close { thread: id.clone() });
                self.state.delete_thread(&id);
            }
            Action::Stop(thread) => self.backend.send(Cmd::Cancel { thread }),
            Action::Answer { thread, req, option, label } => {
                if let Some(t) = self.state.thread_mut(&thread) {
                    for i in &mut t.items {
                        if let Item::Permission { req: r, answer, .. } = i {
                            if *r == req {
                                *answer = Some(label.clone());
                            }
                        }
                    }
                }
                self.backend.send(Cmd::Answer { thread, req, option });
            }
            Action::Send(thread) => self.send(&thread),
        }
    }

    fn send(&mut self, thread: &str) {
        let text = self.draft.text.trim().to_string();
        let Some(t) = self.state.thread(thread) else { return };
        if text.is_empty() || t.busy {
            return;
        }
        let (live, connecting, connection, project) = (t.live, t.connecting, t.connection.clone(), t.project.clone());
        self.draft.text.clear();
        self.state.push_user(thread, &text);
        if live {
            self.backend.send(Cmd::Prompt { thread: thread.into(), text });
        } else if !connecting {
            let Some(link) = self.state.connection(&connection).map(Connection::link) else {
                self.state.apply(Event::OpenFailed { thread: thread.into(), error: "This thread's connection was removed.".into() });
                return;
            };
            let cwd = project.and_then(|p| self.state.project(&p).map(|p| p.path.clone())).unwrap_or_else(|| "/".into());
            if let Some(t) = self.state.thread_mut(thread) {
                t.connecting = true;
            }
            self.backend.send(Cmd::Open { thread: thread.into(), link, cwd, prompt: Some(text) });
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        let mut actions = Vec::new();
        self.sidebar(ui, &mut actions);
        self.main_panel(ui, &mut actions);
        self.settings(ui.ctx());
        for a in actions {
            self.apply(a);
        }
        self.save_soon(false);
        if self.dirty {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }

    fn on_exit(&mut self) {
        self.dirty = true;
        self.save_soon(true);
    }
}

impl App {
    fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        egui::Panel::left("sidebar").exact_size(250.0).show(ui, |ui| {
            ui.add_space(6.0);
            ui.heading("V9 Code");
            ui.add_space(6.0);

            let conn = self.connection_for_new();
            if let Some(conn) = &conn {
                let name = |id: &str| self.state.connection(id).map(|c| c.name.clone()).unwrap_or_default();
                egui::ComboBox::from_id_salt("new_conn").width(ui.available_width()).selected_text(name(conn)).show_ui(ui, |ui| {
                    for c in &self.state.connections {
                        ui.selectable_value(&mut self.draft.new_connection, Some(c.id.clone()), &c.name);
                    }
                });
                let project = self.draft.new_project.as_deref().and_then(|p| self.state.project(p)).map(|p| p.name.clone());
                egui::ComboBox::from_id_salt("new_proj").width(ui.available_width()).selected_text(project.unwrap_or_else(|| "No project".into())).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.draft.new_project, None, "No project");
                    for p in &self.state.projects {
                        ui.selectable_value(&mut self.draft.new_project, Some(p.id.clone()), &p.name);
                    }
                });
                if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("New thread")).clicked() {
                    actions.push(Action::NewThread);
                }
            } else if ui.button("Add a connection").clicked() {
                self.settings_open = true;
            }
            ui.separator();

            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 40.0).show(ui, |ui| {
                let mut groups: Vec<(Option<String>, String)> = vec![(None, "No project".into())];
                groups.extend(self.state.projects.iter().map(|p| (Some(p.id.clone()), p.name.clone())));
                for (pid, pname) in groups {
                    let threads: Vec<_> = self.state.threads.iter().filter(|t| t.project == pid).rev().collect();
                    if threads.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(pname).small().weak());
                    for t in threads {
                        let selected = self.state.selected.as_deref() == Some(t.id.as_str());
                        let mark = if t.busy || t.connecting { "… " } else { "" };
                        let resp = ui.selectable_label(selected, format!("{mark}{}", t.title));
                        if resp.clicked() {
                            actions.push(Action::Select(t.id.clone()));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Delete thread").clicked() {
                                actions.push(Action::DeleteThread(t.id.clone()));
                                ui.close();
                            }
                        });
                    }
                    ui.add_space(6.0);
                }
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                if ui.button("Settings").clicked() {
                    self.settings_open = true;
                }
            });
        });
    }

    fn main_panel(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let selected = self.state.selected.clone().filter(|s| self.state.thread(s).is_some());
        let Some(id) = selected else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 3.0);
                    ui.heading("What should we build?");
                    ui.label(if self.state.connections.is_empty() {
                        "Add a connection in Settings: the proxy address and its access token."
                    } else {
                        "Pick a connection and press New thread."
                    });
                });
            });
            return;
        };

        egui::Panel::bottom("composer").show(ui, |ui| {
            ui.add_space(6.0);
            let busy = self.state.thread(&id).is_some_and(|t| t.busy);
            let box_id = ui.make_persistent_id(("composer", &id));
            let focused = ui.ctx().memory(|m| m.has_focus(box_id));
            let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            ui.add(
                egui::TextEdit::multiline(&mut self.draft.text)
                    .id(box_id)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text("Ask anything. Enter sends, Shift+Enter adds a line."),
            );
            ui.horizontal(|ui| {
                if busy {
                    if ui.button("Stop").clicked() {
                        actions.push(Action::Stop(id.clone()));
                    }
                } else if ui.button("Send").clicked() || enter {
                    actions.push(Action::Send(id.clone()));
                }
            });
            ui.add_space(4.0);
        });

        let stick = std::mem::take(&mut self.scroll_down);
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(t) = self.state.thread(&id) else { return };
            let conn = self.state.connection(&t.connection).map(|c| c.name.clone()).unwrap_or_else(|| "(removed)".into());
            let status = if t.connecting { "connecting…" } else if t.busy { "working…" } else if t.live { "connected" } else { "not connected" };
            ui.horizontal(|ui| {
                ui.heading(&t.title);
                ui.label(RichText::new(format!("{conn} · {status}")).weak());
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if stick {
                    ui.ctx().request_repaint();
                }
                for (n, item) in t.items.iter().enumerate() {
                    ui.push_id(n, |ui| item_ui(ui, &id, item, actions));
                    ui.add_space(8.0);
                }
            });
        });
    }

    fn settings(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut probe: Option<String> = None;
        egui::Window::new("Settings").open(&mut open).default_width(520.0).show(ctx, |ui| {
            ui.heading("Connections");
            ui.label(RichText::new("Each connection is a V9 proxy address plus its access token.").weak());
            let mut remove = None;
            for c in &mut self.state.connections {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&c.name).strong());
                        if ui.small_button("Test").clicked() {
                            probe = Some(c.id.clone());
                        }
                        if ui.small_button("Remove").clicked() {
                            remove = Some(c.id.clone());
                        }
                    });
                    ui.label(format!("{}{}", c.address, if c.agent.is_empty() { String::new() } else { format!("  ·  agent {}", c.agent) }));
                    if let Some(r) = self.probes.get(&c.id) {
                        ui.label(r.as_str());
                    }
                });
            }
            if let Some(id) = remove {
                self.state.delete_connection(&id);
                self.dirty = true;
            }
            ui.add_space(6.0);
            ui.label("Add a connection");
            egui::Grid::new("add_conn").num_columns(2).show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut self.add_connection.name);
                ui.end_row();
                ui.label("Address");
                ui.add(egui::TextEdit::singleline(&mut self.add_connection.address).hint_text("192.168.1.8:8765"));
                ui.end_row();
                ui.label("Access token");
                ui.add(egui::TextEdit::singleline(&mut self.add_connection.token).password(true).hint_text("Token"));
                ui.end_row();
                ui.label("Agent name");
                ui.add(egui::TextEdit::singleline(&mut self.add_connection.agent).hint_text("Default"));
                ui.end_row();
            });
            let c = &self.add_connection;
            let ok = !c.address.trim().is_empty() && !c.token.is_empty();
            if ui.add_enabled(ok, egui::Button::new("Add connection")).clicked() {
                let mut c = std::mem::take(&mut self.add_connection);
                c.id = new_id();
                c.address = c.address.trim().to_string();
                if c.name.trim().is_empty() {
                    c.name = c.address.clone();
                }
                self.state.connections.push(c);
                self.dirty = true;
            }

            ui.separator();
            ui.heading("Projects");
            ui.label(RichText::new("A project is a directory on the machine the agent runs on.").weak());
            let mut remove = None;
            for p in &self.state.projects {
                ui.horizontal(|ui| {
                    ui.label(format!("{}  ·  {}", p.name, p.path));
                    if ui.small_button("Remove").clicked() {
                        remove = Some(p.id.clone());
                    }
                });
            }
            if let Some(id) = remove {
                self.state.delete_project(&id);
                self.dirty = true;
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.add_project.name).hint_text("Name").desired_width(120.0));
                ui.add(egui::TextEdit::singleline(&mut self.add_project.path).hint_text("/path/on/the/agent/machine").desired_width(240.0));
                let ok = !self.add_project.path.trim().is_empty();
                if ui.add_enabled(ok, egui::Button::new("Add project")).clicked() {
                    let mut p = std::mem::take(&mut self.add_project);
                    p.id = new_id();
                    p.path = p.path.trim().to_string();
                    if p.name.trim().is_empty() {
                        p.name = p.path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("project").to_string();
                    }
                    self.state.projects.push(p);
                    self.dirty = true;
                }
            });
        });
        if let Some(id) = probe {
            if let Some(c) = self.state.connection(&id) {
                self.probes.insert(id.clone(), "Testing…".into());
                self.backend.send(Cmd::Probe { connection: id, link: c.link() });
            }
        }
        self.settings_open = open;
    }
}

fn card(ui: &mut egui::Ui, fill: Color32, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(fill).corner_radius(8).inner_margin(Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

fn item_ui(ui: &mut egui::Ui, thread: &str, item: &Item, actions: &mut Vec<Action>) {
    let v = ui.visuals().clone();
    match item {
        Item::User(t) => card(ui, v.faint_bg_color, |ui| {
            ui.label(RichText::new("You").small().weak());
            ui.label(t);
        }),
        Item::Agent(t) => markdown(ui, t),
        Item::Thought(t) => {
            egui::CollapsingHeader::new(RichText::new("Thinking").weak()).show(ui, |ui| {
                ui.label(RichText::new(t).weak());
            });
        }
        Item::Tool(t) => card(ui, v.extreme_bg_color, |ui| {
            let (mark, color) = match t.status.as_str() {
                "completed" => ("done", Color32::from_rgb(80, 170, 100)),
                "failed" => ("failed", Color32::from_rgb(210, 90, 80)),
                "in_progress" => ("running", Color32::from_rgb(200, 160, 60)),
                _ => ("pending", v.weak_text_color()),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("[{mark}]")).color(color).monospace());
                ui.label(RichText::new(&t.title).strong());
                if !t.kind.is_empty() {
                    ui.label(RichText::new(&t.kind).weak());
                }
            });
            if !t.text.is_empty() {
                egui::CollapsingHeader::new("Output").id_salt(&t.id).show(ui, |ui| {
                    ui.label(RichText::new(&t.text).monospace());
                });
            }
        }),
        Item::Permission { req, title, options, answer } => card(ui, Color32::from_rgb(70, 55, 20), |ui| {
            ui.label(RichText::new("Permission requested").small());
            ui.label(RichText::new(title).strong());
            match answer {
                Some(a) => {
                    ui.label(RichText::new(format!("Answered: {a}")).weak());
                }
                None => {
                    ui.horizontal_wrapped(|ui| {
                        for o in options {
                            if ui.button(&o.name).clicked() {
                                actions.push(Action::Answer { thread: thread.into(), req: req.clone(), option: Some(o.id.clone()), label: o.name.clone() });
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            actions.push(Action::Answer { thread: thread.into(), req: req.clone(), option: None, label: "Cancelled".into() });
                        }
                    });
                }
            }
        }),
        Item::Plan(rows) => card(ui, v.faint_bg_color, |ui| {
            ui.label(RichText::new("Plan").small().weak());
            for r in rows {
                let mark = match r.status.as_str() {
                    "completed" => "[x]",
                    "in_progress" => "[~]",
                    _ => "[ ]",
                };
                ui.label(format!("{mark} {}", r.content));
            }
        }),
        Item::Notice(t) => {
            ui.label(RichText::new(t).color(Color32::from_rgb(210, 110, 90)));
        }
    }
}

/// egui ships no CJK glyphs; borrow a system font, behind the Latin ones, when there is one.
pub fn install_fonts(ctx: &egui::Context) {
    const FACES: &[(&str, u32)] = &[
        ("/System/Library/Fonts/PingFang.ttc", 0),
        ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ("C:\\Windows\\Fonts\\msyh.ttc", 0),
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
    ];
    let Some(data) = FACES.iter().find_map(|(path, index)| {
        let mut d = FontData::from_owned(std::fs::read(path).ok()?);
        d.index = *index;
        Some(d)
    }) else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("cjk".into(), Arc::new(data));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_blocks() {
        let text = "# Title\nfirst line\nsecond line\n\n- one\n* two\n```rust\nlet x = 1;\n\nlet y = 2;\n```\nafter";
        assert_eq!(
            blocks(text),
            vec![
                Block::Heading(1, "Title".into()),
                Block::Para("first line\nsecond line".into()),
                Block::Bullet("one".into()),
                Block::Bullet("two".into()),
                Block::Code("let x = 1;\n\nlet y = 2;".into()),
                Block::Para("after".into()),
            ]
        );
    }

    #[test]
    fn a_streaming_fence_renders_as_code() {
        assert_eq!(blocks("text\n```\nopen"), vec![Block::Para("text".into()), Block::Code("open".into())]);
    }

    #[test]
    fn hashes_without_a_space_are_text() {
        assert_eq!(blocks("#hashtag"), vec![Block::Para("#hashtag".into())]);
        assert_eq!(blocks("####### seven"), vec![Block::Para("####### seven".into())]);
    }
}

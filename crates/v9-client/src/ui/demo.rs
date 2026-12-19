//! Scripted demo mode (`V9_DEMO`) used for screenshots.

use super::*;

impl App {
    pub(super) fn run_demo(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.demo.take() else { return };
        d.frame += 1;
        if d.frame == 3 && std::env::var_os("V9_DEMO_SETTINGS").is_some() {
            // look at the settings window instead of a conversation
            self.settings_open = std::env::var("V9_DEMO_PROJECT").is_err();
            self.adding_project = std::env::var("V9_DEMO_PROJECT").as_deref() == Ok("add");
            self.settings_page = std::env::var("V9_DEMO_PAGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            if let Ok(address) = std::env::var("V9_DEMO_ADDRESS") {
                self.add_connection.address = address;
                self.add_connection.token = "not-a-real-token".into();
            }
            if std::env::var_os("V9_DEMO_QUOTA").is_some() {
                let now = now_secs();
                for c in self.state.connections.clone() {
                    self.state.limits.push((c.id, vec![
                        crate::model::QuotaWindow { window: "five_hour".into(), used: 0.38, resets_at: now + 2 * 3600 + 24 * 60 },
                        crate::model::QuotaWindow { window: "seven_day".into(), used: 0.44, resets_at: now + 4 * 86_400 },
                    ]));
                }
            }
            d.sent = d.prompts.len();
            d.typed = true;
            d.frame = 40;
            for c in self.state.connections.clone() {
                self.probes.insert(c.id.clone(), "Testing…".into());
                self.backend.send(Cmd::Probe { connection: c.id.clone(), link: c.link() });
            }
        }
        if d.frame == 3 && self.state.threads.is_empty() {
            // nothing to drive: just show the start page
            d.sent = d.prompts.len();
            d.typed = true;
            d.frame = 40;
        }
        if d.frame == 12 {
            if let Ok(text) = std::env::var("V9_DEMO_DRAFT") {
                // text already typed into the inputs, to look at how it sits in them
                self.draft.text = text.clone();
                self.draft.search = text.clone();
                self.add_connection.name = text;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        let thread = self.state.threads.first().map(|t| t.id.clone());
        if let Some(id) = thread {
            if d.frame == 3 {
                self.state.selected = Some(id.clone());
                self.changes_open = true;
                self.terminal_open = true;
                self.pane_open = true;
                self.active = if std::env::var("V9_DEMO_TAB").as_deref() == Ok("terminal") { Pane::Terminal } else { Pane::Changes };
                self.compare = Compare::Head;
                self.want_diff = true;
                if std::env::var("V9_DEMO_TAB").as_deref() == Ok("none") {
                    // the launcher an empty pane shows
                    self.changes_open = false;
                    self.terminal_open = false;
                    d.typed = true;
                } else {
                    // the demo types into the shell whichever tab is in front
                    self.start_terminal(&id);
                }
            }
            // one prompt after another, each once the previous turn is over
            let (busy, connecting) = self.state.thread(&id).map(|t| (t.busy, t.connecting)).unwrap_or_default();
            if d.frame >= 3 && !busy && !connecting && d.sent < d.prompts.len() {
                self.draft.text = d.prompts[d.sent].clone();
                self.send(&id);
                d.sent += 1;
            }
            let live = self.state.thread(&id).is_some_and(|t| t.live);
            if live && !d.typed && self.state.thread(&id).is_some_and(|t| t.terminals.is_empty() && t.terminal_error.is_none()) {
                self.start_terminal(&id);
            }
            if live && d.frame > 3 && d.sent == d.prompts.len() {
                self.want_diff = self.want_diff || d.frame % 10 == 0;
                if let Some(term) = self.state.thread(&id).and_then(|t| t.terminals.first()).filter(|t| !d.typed && !t.parser.lock().unwrap().screen().contents().trim().is_empty()) {
                    let data = b"echo \"V9 terminal works\"; ls --color=auto 2>/dev/null || ls -G; printf '\\033[31mred\\033[0m \\033[1;32mbold green\\033[0m\\n'\n".to_vec();
                    self.backend.send(Cmd::TermInput { thread: id.clone(), id: term.id.clone(), data });
                    d.typed = true;
                    d.frame = 40;
                }
            }
        }
        let shoot = if std::env::var_os("V9_DEMO_MENU").is_some() || std::env::var_os("V9_DEMO_PLUS").is_some() || std::env::var_os("V9_DEMO_USAGE").is_some() || std::env::var_os("V9_DEMO_PROJECT").is_some() { 90 } else { 50 };
        if d.typed && d.frame == shoot && !d.asked {
            let out = d.out.clone();
            ctx.request_screenshot(move |img| {
                let mut bytes = format!("P6\n{} {}\n255\n", img.width(), img.height()).into_bytes();
                for p in &img.pixels {
                    bytes.extend_from_slice(&[p.r(), p.g(), p.b()]);
                }
                let _ = std::fs::write(&out, bytes);
                std::process::exit(0);
            });
            d.asked = true;
        }
        if d.frame > 400 {
            eprintln!("demo timed out");
            std::process::exit(2);
        }
        self.demo = Some(d);
    }
}

/// Developer aid: `V9_SNAPSHOT=out.ppm` drives a scripted session (open the first thread, send
/// `V9_DEMO_PROMPT`, open both panels, type into the shell) and saves a screenshot of the window.
pub(super) struct Demo {
    pub(super) out: PathBuf,
    pub(super) prompts: Vec<String>,
    pub(super) sent: usize,
    pub(super) frame: u32,
    pub(super) typed: bool,
    pub(super) asked: bool,
}

impl Demo {
    pub(super) fn from_env() -> Option<Demo> {
        let out = std::env::var_os("V9_SNAPSHOT")?.into();
        let prompts = std::env::var("V9_DEMO_PROMPT").unwrap_or_else(|_| "echo:hello".into()).split('|').map(String::from).collect();
        Some(Demo { out, prompts, sent: 0, frame: 0, typed: false, asked: false })
    }
}

pub(super) static DEMO_USAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) static DEMO_PLUS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) static DEMO_OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

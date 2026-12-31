//! The egui front end. Drawing code only collects [`Action`]s; they are applied after the
//! frame so state is never mutated while it is being iterated.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Key, Margin, Modifiers, RichText};

use crate::attach;
use crate::devices;
use crate::i18n::{self, tr, trf};
use v9_core::acp::{self, ChoiceKind};
use crate::icons::{self, Icon};
use crate::model::{new_id, Connection, Event, Item, Project, State};
use crate::runtime::{Backend, Cmd, Out};
use crate::store;
use crate::terminal;
use crate::theme::{self, Tip};

pub(crate) mod document;
mod account;
mod alerts;
mod permission;
mod admin;
mod awake;
mod device_icon;
mod notices;
mod actions;
mod artifact;
mod chat;
mod question;
mod remote;
mod chat_layout;
mod composer;
mod composer_footer;
mod demo;
mod dialogs;
mod diff;
mod draft;
mod events;
mod items;
mod markdown;
mod menus;
mod messages;
mod panes;
mod send;
mod settings;
mod settings_voice;
mod settings_widgets;
mod skills_page;
mod mobile;
mod sidebar;
mod cli;
mod agent_ops;
mod bot_report;
mod contacts;
mod dm_assist;
mod issue_assist;
mod resident;
mod direct;
mod teams;
mod statusbar;
mod style;
mod tabs;
mod target;
mod topbar;
mod rail;
mod side_file;
mod file_win;
mod trend;
pub mod file_menu;
mod usage;
mod usage_resets;
mod voice_ui;
mod widgets;
mod window;
#[cfg(target_os = "macos")]
mod about_menu;
#[cfg(test)]
mod tests;

pub use self::artifact::*;
pub use self::markdown::*;
use self::settings_widgets::*;
use self::skills_page::SkillsView;
use self::{demo::*, draft::*, send::*, settings::*, widgets::*};
pub use self::style::*;
pub(crate) use self::{diff::diff_lines, widgets::{dialog_button, primary_button}};
use self::{chat_layout::*, items::*, menus::*, messages::*, usage::*, voice_ui::*, window::*};

/// The tabs of the right-hand pane.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pane {
    Changes,
    Terminal,
    Browser,
    Simulator,
    /// The git state of a project: changes, commit, branches.
    Source,
    /// A file opened to the side, shown as it is.
    File,
}

enum Action {
    NewThread,
    NewThreadIn(Option<String>),
    /// Opens the start page with this project chosen, to begin a conversation in it.
    StartIn(String),
    PinProject(String),
    EditProject(String),
    RevealProject(String),
    RemoveProject(String),
    Select(String),
    Send(String),
    Stop(String),
    /// Changes the permission mode or the model of a thread's session.
    SetChoice { thread: String, kind: v9_core::acp::ChoiceKind, via: v9_core::acp::Via, value: String },
    Answer { thread: String, req: String, option: Option<String>, label: String },
    /// The user picked how permission requests of a thread are answered.
    SetPerm { thread: String, policy: crate::model::PermPolicy },
    RenameRemoteThread(String),
    DeleteThread(String),
    ToggleChanges,
    TogglePane,
    OpenTab(Pane),
    CloseTab(Pane),
    /// Send from the start page: a new thread, then its first message.
    StartThread,
    ToggleTerminal,
    ToggleBrowser,
    TogglePaneMax,
    TermInput { thread: String, id: String, data: Vec<u8> },
    TermResize { thread: String, id: String, cols: u16, rows: u16 },
    TermRestart(String, String),
    /// Another shell, in a tab of its own.
    NewTerminal(String),
    SelectTerm(String, String),
    CloseTerm(String, String),
    RefreshDiff,
    Compare(Compare),
    /// Opens the Changes panel on what one turn changed.
    ShowChanges(String),
    /// One file of a turn's changes: the side pane shows just its diff.
    ShowFile { checkpoint: String, path: String },
    ClearFocus,
    Checkpoint(String),
    /// Shrinks the thread's context: the agent's own /compact, or a summary carried to a fresh session.
    Compact(String),
    AskRestore { thread: String, id: String, label: String },
    ConfirmRestore,
    CancelRestore,
    /// Starts a new thread from a message of this one.
    Fork { thread: String, index: usize },
    /// Takes a message and what follows out of the conversation.
    Rewind { thread: String, index: usize },
    /// Continue this thread with another configured agent.
    SwitchAgent { thread: String, connection: String },
    /// Quotes a message in the box.
    AttachMessage(String),
    /// Sends the edited text of an earlier message in its place.
    EditSend { thread: String, index: usize, text: String, pics: Vec<String> },
}

/// What the Changes panel compares the working tree against.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Compare {
    /// The checkpoint taken before the latest prompt: "what the agent did this turn".
    #[default]
    Latest,
    Head,
    Checkpoint(String),
}

/// The right-click menu of one message.
struct CtxMenu {
    pos: egui::Pos2,
    thread: String,
    /// The item in the thread, and whether it is the user's own message.
    index: usize,
    user: bool,
    /// The message without markup, and as written.
    plain: String,
    markdown: String,
    /// Some of its text was selected when the menu opened (and went to the clipboard).
    selection: bool,
}

/// Call before handling Enter shortcuts in a focused multiline editor.
/// Paste uses TextEdit's native selection and undo handling without reading the clipboard.
pub(crate) fn multiline_shortcuts(ui: &egui::Ui) {
    ui.input_mut(|input| {
        for event in &mut input.events {
            if let egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } = event {
                if (modifiers.shift || modifiers.ctrl) && !modifiers.alt && !modifiers.mac_cmd {
                    *event = egui::Event::Paste("\n".into());
                }
            }
        }
    });
}

// ACP delivers these prompts as ordinary streamed agent text.
fn choice_prompt(text: &str) -> Option<(&str, Vec<&str>)> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let title = lines.next()?.trim_matches('*').trim();
    if !title.ends_with(['?', '？']) || title.len() > 500 {
        return None;
    }
    let mut options = Vec::new();
    for line in lines {
        let body = ["- ", "* ", "• ", "+ "].iter().find_map(|prefix| line.strip_prefix(prefix))
            .or_else(|| {
                let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
                if rest == line { return None; }
                rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")).or_else(|| rest.strip_prefix('、'))
            })?.trim().trim_matches('*').trim();
        if body.is_empty() || body.len() > 600 || options.len() >= 10 || options.contains(&body) {
            return None;
        }
        options.push(body);
    }
    (options.len() >= 2).then_some((title, options))
}

const CHOICE_DELAY: Duration = Duration::from_millis(650);

struct StreamedQuestion {
    selected: Option<usize>,
    draft: String,
    text: String,
    updated: Instant,
    notified: bool,
}

struct LiveQuestion {
    selected: Option<usize>,
    draft: String,
    notified: bool,
    title: String,
    options: Vec<String>,
    reply: tokio::sync::oneshot::Sender<String>,
}

pub struct App {
    /// A newer release on GitHub, once the background check finds one.
    update: crate::update::Shared,
    /// The version in the top bar was clicked: when the answer arrived (None while it is awaited), so the
    /// answer is shown beside the version for a few seconds.
    version_check: Option<Option<Instant>>,
    state: State,
    backend: Backend,
    path: PathBuf,
    draft: Draft,
    bot_drafts: HashMap<Option<String>, Draft>,
    settings_open: bool,
    /// Which settings page is showing (index into `SETTINGS_PAGES`).
    settings_page: usize,
    /// The platform account: signed in or not, and the user's picture.
    account: crate::account::Account,
    avatar_tex: account::AvatarTexture,
    login: account::LoginPage,
    /// Sessions with other devices: this window controlling one, or being controlled.
    remote: crate::remote::manager::Manager,
    remote_ui: remote::RemoteUi,
    settings_search: String,
    agent_usage: HashMap<String, usage_resets::AgentUsage>,
    /// The Skills page of the settings.
    direct: direct::Direct,
    bot_sidebar: bool,
    /// Bots the user just named with an @, and when: each answers "I'm here!" over its face for a moment.
    greet: Vec<(String, std::time::Instant)>,
    /// The bot whose message `send` is putting into a conversation (it shows under the bot's name and face).
    speaking_bot: Option<String>,
    /// Tasks for a bot that is busy with another one: (message, the conversation it came from), in order, by the bot's own conversation.
    missions: HashMap<String, std::collections::VecDeque<(String, String)>>,
    /// When each resident bot last listened in on a conversation: (conversation, bot).
    watch_at: HashMap<(String, String), Instant>,
    /// When a bot last answered a person on its own (private chats), for the hourly limit.
    dm_auto: HashMap<u64, Vec<Instant>>,
    /// The same for the comments of team issues, per issue.
    issue_auto: HashMap<u64, Vec<Instant>>,
    bot_editor: Option<crate::model::Bots>,
    skills: SkillsView,
    probes: std::collections::HashMap<String, String>,
    /// The version of the platform's connection list the connections were last matched with.
    presets_seen: u64,
    /// Picks the limits made for a thread (thread, kind and the value that was replaced), so a refusal is not asked again.
    enforced: std::collections::HashSet<(String, String)>,
    /// What each server (by host) last said about its memory, for the trend in the connection settings.
    server_stats: std::collections::HashMap<String, trend::ServerStats>,
    /// The range the memory trend shows: `30m`, `1h` or `24h`.
    trend_range: String,
    add_connection: Connection,
    /// The connection the form is changing, when it is not adding one.
    editing_connection: Option<String>,
    /// What the form's address and token (the key) turned up when asked which agents the proxy has.
    sniffed: Option<(String, Sniff)>,
    /// The key last typed and when, so a request goes out once typing pauses.
    sniff_due: Option<(String, Instant)>,
    adding_project: bool,
    /// The project the dialog is changing, when it is not creating one.
    editing_project: Option<String>,
    add_project: Project,
    /// Folders picked in the add-project dialog (several can be added at once).
    add_paths: Vec<String>,
    dirty: bool,
    last_save: Instant,
    scroll_down: bool,
    /// Set by the jump-to-latest button: scroll to the end on the next frame.
    jump_bottom: bool,
    /// When each running thread started its turn, for the elapsed-time line.
    busy_since: HashMap<String, Instant>,
    /// Why the last pasted image was refused, shown in the box until the next paste.
    paste_error: Option<String>,
    /// The message box shows more than one line (or pictures): it opens up (see `composer`).
    composer_multi: bool,
    voice: crate::voice::Voice,
    /// Whisper language code for dictation; empty detects it.
    voice_lang: String,
    /// The waveform button was used: send when the text arrives.
    voice_send: bool,
    voice_error: Option<String>,
    voice_fetching: bool,
    /// Microphones found the last time the menu was opened.
    voice_devices: Vec<String>,
    /// The current recording was started by pressing the button (hold to record), so letting go ends it.
    voice_held: bool,
    /// The right-click menu of a message, while it is open.
    ctx_menu: Option<CtxMenu>,
    /// A sent message being edited: its thread, its item, the text so far.
    editing: Option<(String, usize, String, Vec<String>)>,
    /// Where the conversation is on screen, and a right-click in it that was kept from egui (so the
    /// selected text stays selected) for the message menu.
    chat_rect: Option<egui::Rect>,
    /// Whether the active view's sidebar is visible beside the icon rail.
    sidebar_open: bool,
    /// The left sidebar shows Git instead of chats or files.
    source_sidebar: bool,
    mobile: mobile::Pairing,
    teams: teams::Teams,
    /// The address book is in the main area.
    contacts_open: bool,
    contacts_search: String,
    /// The person whose remark and other names are being edited: (user, remark, other names as typed).
    contacts_edit: Option<(u64, String, String)>,
    cli: crate::cli_manager::Manager,
    /// The widths and animation state used by the window layout.
    side_w: f32,
    side_gen: u32,
    pane_w: f32,
    pane_t: f32,
    prev_pane_open: bool,
    last_screen_w: f32,
    code_w: f32,
    side_auto_folded: bool,
    last_min_w: f32,
    /// Threads visited, for the back and forward buttons: the list, where we are in it, the thread
    /// seen last frame, and whether the change came from the buttons themselves.
    nav: Vec<String>,
    nav_pos: usize,
    nav_last: Option<String>,
    nav_moving: bool,
    secondary_pos: Option<egui::Pos2>,
    /// Code mode: the explorer and the editor tabs.
    code: crate::code::CodeView,
    scm: crate::scm::Scm,
    source_count: sidebar::SourceCount,
    /// Where the composer box was drawn last frame: the + menu opens above it.
    box_rect: Option<egui::Rect>,
    /// Height of the floating message box with its status line (it covers the end of the conversation).
    composer_h: f32,
    /// Measured height of each laid-out message (keyed by thread, index, width and length), so
    /// messages far off screen are skipped instead of laid out again every frame.
    heights: HashMap<u64, (usize, f32, f32)>,
    /// What the conversation showed last frame: whether it was at the end decides how unmeasured
    /// messages far above are treated.
    chat_view: Option<ChatView>,
    /// Where the last frame laid each message of the user in the conversation: thread, then item index and its top in the content.
    chat_marks: (String, Vec<(usize, f32)>),
    /// A message the outline was asked to go to: thread, item index, frames left to settle.
    jump_to: Option<(String, usize, u8)>,
    /// Whether messages never laid out are given a guessed height while far off screen.
    estimate_cold: bool,
    chat_stats: ChatStats,
    /// A picture from the message box shown large over the window.
    viewing: Option<egui::TextureHandle>,
    /// The pixels of what `viewing` shows (at full size), for copying it.
    viewing_pic: Option<Arc<egui::ColorImage>>,
    /// Threads whose agent the app has already tried to start by itself.
    started: std::collections::HashSet<String>,
    /// Threads whose connection dropped: the attempt about to be made and when.
    reconnect: HashMap<String, (u32, Instant)>,
    /// Holds off the Mac's idle sleep while an agent works.
    awake: awake::Awake,
    /// Threads whose session was just opened and is being put back to the user's mode, model and effort:
    /// what is still to change, or `None` until the session's own choices have arrived.
    restoring: HashMap<String, Option<Vec<(ChoiceKind, String)>>>,
    /// Threads whose reconnecting ran out of tries, and when: said above the box for a while.
    gave_up: HashMap<String, Instant>,
    /// Threads whose connection dropped in the middle of a turn, and when: once the agent is
    /// back, it is told to carry on with the unfinished work.
    interrupted: HashMap<String, Instant>,
    /// Threads waiting for the summary that replaces their session's context.
    compacting: std::collections::HashSet<String>,
    /// The row picked in the list that opens when the message starts with "/", and the text the
    /// list was closed (Esc) for.
    slash_sel: usize,
    slash_dismissed: Option<String>,
    /// The error line above the box as it was last seen, and since when (it goes away by itself).
    notice_seen: Option<(String, Instant)>,
    /// Put the cursor in the message box on the next frame.
    focus_box: bool,
    /// Messages typed while a thread is busy; each is sent when the turn ends.
    queue: HashMap<String, Vec<Queued>>,
    /// Successful turns awaiting the next switch away from the app.
    completed_threads: std::collections::HashSet<String>,
    pending_notices: HashMap<String, (String, Instant)>,
    permission: permission::Permission,
    notice_clicks: (std::sync::mpsc::Sender<String>, std::sync::mpsc::Receiver<String>),
    /// What was typed into a notification of the system: which notice (a person) and the words.
    notice_replies: (std::sync::mpsc::Sender<NoticeReply>, std::sync::mpsc::Receiver<NoticeReply>),
    /// The notification center (the bell in the status bar).
    notices: notices::Notices,
    questions: HashMap<String, StreamedQuestion>,
    permission_notices: HashMap<String, Vec<String>>,
    live_questions: HashMap<String, std::collections::VecDeque<LiveQuestion>>,
    demo: Option<Demo>,
    /// Nobody can use the window without signing in (off in the tests of the rest of the window).
    pub(super) require_login: bool,
    /// The right-hand pane is shown (its tabs keep their state while it is hidden).
    pane_open: bool,
    /// The side pane fills the window, the session hidden.
    pane_max: bool,
    /// Which tabs are open, and which one is in front.
    changes_open: bool,
    source_open: bool,
    file_open: bool,
    /// The file the File tab shows.
    side_file: Option<side_file::SideFile>,
    /// The file in a window of its own beside the main one (see `file_win`).
    file_win: Option<file_win::FileWin>,
    /// The frame is drawing the file window (its title bar and status bar carry what the pane's header does).
    in_file_win: bool,
    /// The project explicitly selected in source control.
    scm_project: Option<String>,
    terminal_open: bool,
    browser_open: bool,
    sim_open: bool,
    /// Visible WebKit area in egui points for this frame.
    #[cfg(target_os = "macos")]
    browser_rect: Option<egui::Rect>,
    browser_url: String,
    dev_tex: [Option<(u64, egui::TextureHandle)>; 2],
    /// Where a drag on the simulator picture started.
    sim_drag: Option<egui::Pos2>,
    active: Pane,
    compare: Compare,
    /// The one file the Changes tab shows, when it was opened from a file row.
    focus_file: Option<String>,
    want_diff: bool,
    confirm_restore: Option<(String, String, String)>,
    /// Turns whose changes were undone from the conversation (checkpoint ids).
    undone: std::collections::HashSet<String>,
}

impl App {
    pub fn new(ctx: egui::Context, path: PathBuf) -> App {
        let state = store::load(&path);
        Self::from_state(ctx, path, state)
    }

    pub fn from_state(ctx: egui::Context, path: PathBuf, state: State) -> App {
        #[cfg(all(target_os = "macos", not(test)))]
        devices::native::enable();
        devices::set_ctx(&ctx);
        let repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        #[cfg(target_os = "macos")]
        crate::mac::stay_responsive();
        crate::local::set_agent_terminal(state.agent_terminal);
        crate::local::set_agent_app(state.agent_app);
        crate::local::set_agent_http(state.agent_http);
        crate::local::set_browser_visible(state.browser_visible);
        crate::voice::set_selected(&state.voice_model);
        // not in tests: the choices are one for the whole process, and every test builds an app (see `skills::CHOICES_TEST_LOCK`)
        if !cfg!(test) {
            crate::skills::set_choices(state.skills_choices.clone());
            crate::skills::set_audiences(state.skills_audiences.clone());
        }
        let voice_lang = state.voice_lang.clone();
        let fold_memory = state.code_folds.clone();
        let (code_tabs, code_scroll, code_active, code_front, editor_opts) = (state.code_tabs.clone(), state.code_scroll.clone(), state.code_active, state.code_front, state.editor);
        i18n::apply(&state.language);
        if !state.theme.is_empty() {
            apply_theme(&ctx, &state.theme);
        }
        let mut teams = teams::Teams::default();
        teams.load_gitlab(&path);
        let app = App {
            update: crate::update::spawn(repaint.clone()),
            version_check: None,
            settings_open: state.connections.is_empty(),
            settings_page: SETTINGS_PAGES.iter().position(|page| page.title == "Connections").unwrap_or(0),
            account: crate::account::Account::load(crate::account::path_for(&path), repaint.clone()),
            avatar_tex: None,
            login: Default::default(),
            remote: Default::default(),
            remote_ui: Default::default(),
            settings_search: String::new(),
            agent_usage: HashMap::new(),
            direct: Default::default(),
            bot_sidebar: false,
            greet: Vec::new(),
            speaking_bot: None,
            missions: HashMap::new(),
            watch_at: HashMap::new(),
            dm_auto: HashMap::new(),
            issue_auto: HashMap::new(),
            bot_editor: None,
            skills: SkillsView::default(),
            state,
            backend: Backend::start(repaint.clone()),
            path,
            draft: Draft::default(),
            bot_drafts: HashMap::new(),
            probes: Default::default(),
            presets_seen: 0,
            enforced: Default::default(),
            server_stats: Default::default(),
            trend_range: "1h".into(),
            add_connection: Connection::default(),
            editing_connection: None,
            sniffed: None,
            sniff_due: None,
            adding_project: false,
            editing_project: None,
            add_project: Project::default(),
            add_paths: Vec::new(),
            dirty: false,
            last_save: Instant::now(),
            scroll_down: false,
            jump_bottom: false,
            busy_since: HashMap::new(),
            paste_error: None,
            composer_multi: false,
            voice: Default::default(),
            voice_lang,
            voice_send: false,
            voice_error: None,
            voice_fetching: false,
            voice_devices: Vec::new(),
            voice_held: false,
            ctx_menu: None,
            editing: None,
            chat_rect: None,
            sidebar_open: true,
            source_sidebar: false,
            mobile: Default::default(),
            teams,
            contacts_open: false,
            contacts_search: String::new(),
            contacts_edit: None,
            cli: crate::cli_manager::Manager::default(),
            side_w: 310.0,
            side_gen: 0,
            pane_w: 480.0,
            pane_t: 0.0,
            prev_pane_open: false,
            last_screen_w: 0.0,
            code_w: 300.0,
            side_auto_folded: false,
            last_min_w: 0.0,
            nav: Vec::new(),
            nav_pos: 0,
            nav_last: None,
            nav_moving: false,
            secondary_pos: None,
            scm: crate::scm::Scm::default(),
            source_count: Default::default(),
            code: {
                // developer aid: V9_DEMO_CODE=<file> starts in code mode with that file open
                let mut v = crate::code::CodeView::default();
                v.fold_memory = fold_memory;
                v.opts = editor_opts;
                v.restore_tabs(&code_tabs, &code_scroll, code_active, code_front);
                if let Some(f) = std::env::var_os("V9_DEMO_CODE") {
                    v.open(std::path::Path::new(&f));
                }
                if let Ok(q) = std::env::var("V9_DEMO_FIND") {
                    v.demo(&q, &[(5, 9), (62, 66)]);
                }
                if let Ok(l) = std::env::var("V9_DEMO_FOLD") {
                    v.demo_fold(&l.split(',').filter_map(|n| n.parse().ok()).collect::<Vec<_>>());
                }
                if let Some((a, b)) = std::env::var("V9_DEMO_TOCHAT").ok().and_then(|v| v.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))) {
                    v.demo_to_chat(a, b);
                }
                if let Ok(q) = std::env::var("V9_DEMO_SEARCH") {
                    v.demo_search(&q, std::env::var("V9_DEMO_REPLACE").ok().as_deref());
                }
                if let Some(n) = std::env::var("V9_DEMO_CARET").ok().and_then(|n| n.parse().ok()) {
                    v.demo_caret(n);
                }
                if let Some(n) = std::env::var("V9_DEMO_SCROLL").ok().and_then(|n| n.parse().ok()) {
                    v.demo_scroll(n);
                }
                v
            },
            box_rect: None,
            composer_h: 90.0,
            heights: HashMap::new(),
            chat_view: None,
            chat_marks: Default::default(),
            jump_to: None,
            estimate_cold: true,
            chat_stats: ChatStats::default(),
            viewing: None,
            viewing_pic: None,
            started: Default::default(),
            reconnect: HashMap::new(),
            awake: awake::Awake::default(),
            restoring: HashMap::new(),
            gave_up: HashMap::new(),
            interrupted: HashMap::new(),
            compacting: Default::default(),
            slash_sel: 0,
            slash_dismissed: None,
            notice_seen: None,
            focus_box: false,
            queue: HashMap::new(),
            completed_threads: Default::default(),
            pending_notices: HashMap::new(),
            permission: Default::default(),
            notice_clicks: std::sync::mpsc::channel(),
            notice_replies: std::sync::mpsc::channel(),
            notices: Default::default(),
            require_login: !cfg!(test),
            questions: HashMap::new(),
            permission_notices: HashMap::new(),
            live_questions: HashMap::new(),
            demo: Demo::from_env(),
            pane_open: false,
            pane_max: false,
            changes_open: false,
            source_open: false,
            file_open: false,
            side_file: None,
            file_win: None,
            in_file_win: false,
            scm_project: None,
            terminal_open: false,
            browser_open: false,
            sim_open: false,
            #[cfg(target_os = "macos")]
            browser_rect: None,
            browser_url: String::new(),
            dev_tex: [None, None],
            sim_drag: None,
            active: Pane::Changes,
            compare: Compare::default(),
            focus_file: None,
            want_diff: false,
            confirm_restore: None,
            undone: Default::default(),
        };
        app.install_remote(repaint);
        app
    }

}

impl eframe::App for App {
    /// Runs also while the window is hidden (the display is off, it is covered or minimized), when `ui` does
    /// not: the phone connects, the agents' replies are taken in and the queue is sent through `ui`, so a signed-in
    /// computer asks for its `ui` to run anyway.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let hidden = ctx.input(|i| i.viewport().visible() == Some(false));
        if hidden && self.account.is_signed_in() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // A right-click makes egui drop the text selection. Over the conversation, with something
        // selected, the click is kept back and handled by the message menu alone.
        let Some(rect) = self.chat_rect else { return };
        if !ctx.plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|s| s.lock().has_selection()) {
            return;
        }
        let mut pos = None;
        raw.events.retain(|e| match e {
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, .. } if rect.contains(*at) => {
                if *pressed {
                    pos = Some(*at);
                }
                false
            }
            _ => true,
        });
        if pos.is_some() {
            self.secondary_pos = pos;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx();
        let zoom = ctx.zoom_factor();
        let size = ctx.content_rect().size() * zoom;
        self.dirty |= ctx.input(|input| {
            let v = input.viewport();
            if v.minimized == Some(true) || v.fullscreen == Some(true) || size.min_elem() <= 0.0 {
                return false;
            }
            let maximized = v.maximized.unwrap_or(false);
            let mut changed = self.state.window_maximized != maximized;
            self.state.window_maximized = maximized;
            if !maximized {
                let logical = [size.x.round(), size.y.round()];
                if self.state.window_size != Some(logical) {
                    self.state.window_size = Some(logical);
                    changed = true;
                }
            }
            changed
        });
        #[cfg(target_os = "macos")]
        crate::mac::place_window_buttons(frame, f64::from(BAR_HEIGHT));
        #[cfg(target_os = "macos")]
        if crate::mac::ZOOM_REQUEST.swap(false, std::sync::atomic::Ordering::Relaxed) {
            crate::mac::toggle_zoom(frame);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = frame;
        self.chat_rect = None;
        while let Ok(id) = self.notice_clicks.1.try_recv() {
            self.open_notice(ctx, id);
        }
        // a quick reply typed into a notification of the system goes to that person
        while let Ok((id, text)) = self.notice_replies.1.try_recv() {
            if let Some(user) = id.strip_prefix("peer:").and_then(|u| u.parse::<u64>().ok()) {
                self.direct.reply(user, &text);
                ctx.request_repaint();
            }
        }
        self.tend_account(ctx);
        let events = self.account.take_direct_events();
        self.direct.tick(self.account.session(), events, self.account.identity(), &self.path, ctx);
        self.tend_team_messages(ctx);
        self.tend_remote(ctx);
        self.drain(ctx, ui.input(|i| !i.focused || i.viewport().minimized == Some(true)));
        self.pay_assist();
        let locked = self.require_login && self.demo.is_none() && !self.account.is_signed_in();
        if !locked {
            self.send_queued();
            self.tend_start_thread();
            self.autostart();
            self.reconnect_tick(ui.ctx());
        }
        let working = self.state.threads.iter().any(|t| t.busy || t.connecting) || !self.reconnect.is_empty();
        self.awake.set(working);
        // the computer woke up: its sockets are dead, so connections come back now, not after the next wait
        ui.ctx().request_repaint_after(awake::Awake::look_again_in());
        if self.awake.woke() {
            let now = Instant::now();
            for (n, at) in self.reconnect.values_mut() {
                *n = 1;
                *at = now;
            }
        }
        #[cfg(target_os = "macos")]
        { self.browser_rect = None; }
        self.run_demo(ui.ctx());
        if locked {
            if cfg!(windows) {
                window_edges(ui.ctx());
            }
            #[cfg(target_os = "macos")]
            crate::mac::layout_browser(frame, None, zoom);
            self.login_gate(ui);
            self.save_soon(false);
            return;
        }
        let mut actions = Vec::new();
        // the agent's browser has started: show it
        if devices::take_activated() {
            self.show_tab(Pane::Browser);
        }
        self.file_window(ui.ctx());
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            actions.push(Action::NewThread);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.settings_open = !self.settings_open;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::D)) {
            actions.push(Action::ToggleChanges);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::J)) {
            actions.push(Action::ToggleTerminal);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::B)) {
            actions.push(Action::ToggleBrowser);
        }
        if self.want_diff && self.changes_open && self.pane_open {
            self.request_diff();
        }
        self.track_nav();
        if !self.settings_open && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.toggle_sidebar();
        }
        if cfg!(windows) {
            window_edges(ui.ctx());
        }
        // what the file menus asked for in the last frame
        file_menu::publish_roots(ui.ctx(), self.state.projects.iter().flat_map(|p| p.roots().into_iter().map(std::path::PathBuf::from)).collect());
        // the keys of the file menu act on the file under the pointer, else the one in front
        let hovered_file = file_menu::take_hover(ui.ctx());
        if !self.settings_open {
            if let Some(path) = hovered_file.or_else(|| self.front_file()) {
                file_menu::run_keys(ui.ctx(), &path);
            }
        }
        for cmd in file_menu::take_cmds(ui.ctx()) {
            self.on_file_cmd(cmd);
        }
        #[cfg(target_os = "macos")]
        if about_menu::requested(ui.ctx()) {
            self.open_settings_page("About Us");
        }

        self.topbar(ui, &mut actions);
        self.permission_strip(ui);
        self.statusbar(ui);
        self.cli.poll();
        self.deliver_cli_messages();
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        self.activity_bar(ui);
        self.layout_rules(ui.ctx());
        if self.cli.open {
            let t = std::time::Instant::now();
            self.cli_sidebar(ui);
            let side = t.elapsed();
            self.cli_panel(ui);
            if std::env::var_os("V9_PROFILE").is_some() && t.elapsed() > Duration::from_millis(30) {
                eprintln!("[profile] cli sidebar {side:?}, whole {:?}", t.elapsed());
            }
        } else if self.settings_open {
            self.bot_editor = None;
            self.settings_sidebar(ui);
            self.settings_content(ui);
        } else {
            self.apply_pending_editor_font(ui.ctx());
            self.skills.stale();
            self.close_usage_dialogs();
            if self.state.code_mode && self.code.search_key(ui) {
                self.source_sidebar = false;
                self.show_sidebar();
            }
            if self.state.code_mode || self.teams.open || self.source_sidebar || self.bot_sidebar || self.state.bot.active().is_some() {
                self.direct.select(None);
            }
            self.sidebar(ui, &mut actions);
            // the address book is opened from the team sidebar, and a team project picked there takes its place
            // (code mode does not close it: the Team button leaves it on, and the book is drawn before the code view)
            if self.direct.peer.is_some() || !self.teams.open || self.teams.has_project() || self.source_sidebar || self.settings_open || self.cli.open {
                self.contacts_open = false;
            }
            if self.bot_editor.is_some() {
                self.bot_panel(ui);
            } else if self.contacts_open {
                self.contacts_panel(ui);
            } else if self.direct.peer.is_some() {
                self.direct.face = self.direct.peer
                    .and_then(|id| self.direct.contacts.iter().find(|c| c.id == id))
                    .and_then(|c| c.picture.as_deref())
                    .and_then(|url| self.teams.contact_picture(url));
                // this user's own picture and name, for the small faces of their answers
                self.direct.own_face = self.avatar_tex.as_ref().map(|t| egui::Image::new((t.1.id(), egui::Vec2::splat(22.0))));
                self.direct.own_name = self.account.user().map(|u| u.display_name.clone()).unwrap_or_default();
                self.direct.remarks = self.state.contact_notes.iter().filter(|n| !n.remark.is_empty()).map(|n| (n.user, n.remark.clone())).collect();
                self.direct.panel(ui);
            } else if self.teams.open && self.teams.has_project() {
                self.teams.panel(ui, &self.state.projects, &self.avatar_tex, self.account.session());
            } else if self.source_diff_visible() {
                self.source_diff_panel(ui);
            } else if self.state.code_mode {
                self.code.watch_disk(ui.ctx());
                self.take_code_chat_refs();
                self.code_panel(ui, &mut actions);
            } else {
                self.side_pane(ui, &mut actions);
                if !(self.pane_open && self.pane_max && self.state.selected.is_some()) {
                    self.main_panel(ui, &mut actions);
                    if ui.input(|i| i.focused) && self.chat_rect.is_some() && self.chat_view.as_ref().is_some_and(|v|
                        self.state.selected.as_ref() == Some(&v.thread) && v.content - v.offset - v.view <= 80.) {
                        if let Some(id) = self.state.selected.clone().filter(|id| self.state.thread(id).is_some_and(|t| t.unread_replies > 0)) {
                            self.state.thread_mut(&id).unwrap().unread_replies = 0;
                            self.dirty = true;
                        }
                    }
                }
            }
            self.restore_dialog(ui.ctx(), &mut actions);
            self.add_project_dialog(ui.ctx());
        }
        self.remote_dialogs(ui.ctx());
        if actions.iter().any(|a| matches!(a, Action::Select(_) | Action::NewThread)) {
            self.bot_editor = None;
            self.contacts_open = false;
            self.direct.select(None);
            // picking or starting a thread brings the conversation tab forward
            self.code.file_front = false;
        }
        // the explorer follows the project of the thread picked
        for a in &actions {
            if let Action::Select(id) = a {
                if let Some(pr) = self.state.thread(id).and_then(|t| t.project.clone()).filter(|p| self.state.project(p).is_some()) {
                    self.code.project = Some(pr);
                }
            }
        }
        for a in actions {
            match a {
                Action::EditSend { thread, index, text, pics } => self.edit_send(ui.ctx(), &thread, index, text, pics),
                a => self.apply(a),
            }
        }
        #[cfg(target_os = "macos")]
        if devices::native::enabled() {
            let rect = self.browser_rect.filter(|_| !egui::Popup::is_any_open(ui.ctx()) && ui.ctx().memory(|m| m.top_modal_layer().is_none()));
            crate::mac::layout_browser(frame, rect, zoom);
        }
        self.backend.set_focus(self.state.selected.as_deref());
        self.take_code_folds();
        self.save_soon(false);
        if self.dirty {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
    }

    fn on_exit(&mut self) {
        // the agent's browsers must not outlive the app
        devices::shutdown();
        self.dirty = true;
        self.save_soon(true);
    }
}


/// Window layout limits: the least width the sidebar keeps before it folds away, the least the
/// conversation keeps, the narrowest side pane, and the narrowest window.
const BAR_HEIGHT: f32 = 44.0;
/// A notice (a person) and what was typed into it.
type NoticeReply = (String, String);
const ACTIVITY_WIDTH: f32 = 48.0;
const SIDE_MIN: f32 = 230.0;
const CENTER_MIN: f32 = 440.0;
const PANE_MIN: f32 = 320.0;
const EXPLORER_MIN: f32 = 220.0;
const MIN_WINDOW_W: f32 = 480.0;

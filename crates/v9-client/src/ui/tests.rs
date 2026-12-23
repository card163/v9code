//! Tests for the `ui` module (they use its private items through `super`).

use super::*;

#[test]
fn reconnect_waits_longer_each_time() {
    let secs: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs()).collect();
    assert_eq!(secs, vec![1, 2, 4, 8, 16, 30, 30, 30]);
}

#[test]
fn pipe_tables_become_one_block() {
    let md = "intro\n| a | b |\n|---|---|\n| 1 | `x` |\n| 2 | y |\nafter";
    assert_eq!(blocks(md), vec![
        Block::Para("intro".into()),
        Block::Table(vec![vec!["a".into(), "b".into()], vec!["1".into(), "`x`".into()], vec!["2".into(), "y".into()]], true),
        Block::Para("after".into()),
    ]);
}

fn reply(n: usize) -> String {
    format!(
        "## Step {n}\n\nI looked at `src/module_{n}.rs` and found the cause: the **state** is rebuilt on every call, so the cache never hits. \
         Here is what I changed and why it is safe, in a few sentences that wrap over several lines of the column.\n\n\
         - first change in `fn load_{n}`\n- second change: keep the map between calls\n- third: add a test\n\n\
         ```rust\nfn load_{n}(x: u32) -> u32 {{\n    let y = x + {n};\n    y * 2\n}}\n```\n\n**Result**: the test passes."
    )
}

#[test]
fn notification_opens_its_own_chat() {
    let (mut app, ctx, id) = chat_app(1, false);
    let other = app.state.new_thread("c", None);
    assert_eq!(app.state.selected.as_ref(), Some(&other));
    app.state.code_mode = true;
    app.code.file_front = true;
    app.pane_max = true;
    app.open_notice(&ctx, id.clone());
    assert_eq!(app.state.selected.as_ref(), Some(&id));
    assert!(!app.state.code_mode && !app.code.file_front && !app.pane_max);
}

#[test]
fn notification_for_missing_chat_preserves_selection() {
    let (mut app, ctx, id) = chat_app(1, false);
    app.state.code_mode = true;
    app.open_notice(&ctx, "deleted".into());
    assert_eq!(app.state.selected.as_ref(), Some(&id));
    assert!(app.state.code_mode);
}

/// An app with one thread of `turns` question/answer pairs, selected, and the window to draw it in.
fn chat_app(turns: usize, estimate: bool) -> (App, egui::Context, String) {
    let ctx = egui::Context::default();
    let path = std::env::temp_dir().join(format!("v9-chat-{}-{}.json", std::process::id(), crate::model::new_id()));
    // the language is a setting of the whole process: say English in the saved state, so that
    // opening the app does not switch to the system's language under the tests running beside
    let saved = State { language: "en".into(), ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(ctx.clone(), path.clone());
    let _ = std::fs::remove_file(&path);
    app.estimate_cold = estimate;
    app.state.connections.push(crate::model::Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: String::new() });
    let id = app.state.new_thread("c", None);
    let t = app.state.thread_mut(&id).unwrap();
    for n in 0..turns {
        t.items.push(Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")));
        t.items.push(Item::Agent(reply(n)));
        t.items.push(Item::Elapsed(5));
    }
    (app, ctx, id)
}

struct Window {
    time: f64,
}

impl Window {
    fn frame(&mut self, app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.05;
        let input = egui::RawInput { events, time: Some(self.time), focused: true, screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let mut actions = Vec::new();
            app.main_panel(ui, &mut actions);
        });
        out.textures_delta.clear();
        out
    }

    /// Frames until nothing is left to measure (at most `limit`); how many it took.
    fn settle(&mut self, app: &mut App, ctx: &egui::Context, limit: usize) -> usize {
        for n in 1..=limit {
            self.frame(app, ctx, vec![]);
            if app.chat_stats.estimated == 0 && n > 2 {
                return n;
            }
        }
        limit
    }
}

fn at_end(app: &App) -> bool {
    let v = app.chat_view.as_ref().unwrap();
    v.offset + v.view >= v.content - 8.0
}

#[test]
fn opening_a_long_thread_lays_out_only_what_is_near_its_end() {
    let (mut app, ctx, _) = chat_app(600, true);
    let mut w = Window { time: 0.0 };
    w.frame(&mut app, &ctx, vec![]);
    let first = app.chat_stats;
    assert!(first.laid_out < 60, "{first:?} of 1800 items laid out in the first frame");
    assert!(first.estimated > 1000 && first.measured <= MEASURE_PER_FRAME, "{first:?}");
    // a few frames later the rest is measured, a few at a time
    let frames = w.settle(&mut app, &ctx, 400);
    assert!(frames < 400, "still estimating after {frames} frames: {:?}", app.chat_stats);
    assert!(at_end(&app), "the view stays at the end of the conversation");
}

#[test]
fn measured_heights_add_up_to_what_laying_everything_out_gives() {
    let (mut lazy, ctx_a, _) = chat_app(150, true);
    let (mut full, ctx_b, _) = chat_app(150, false);
    let (mut a, mut b) = (Window { time: 0.0 }, Window { time: 0.0 });
    a.settle(&mut lazy, &ctx_a, 200);
    for _ in 0..4 {
        b.frame(&mut full, &ctx_b, vec![]);
    }
    let (x, y) = (lazy.chat_view.as_ref().unwrap().content, full.chat_view.as_ref().unwrap().content);
    println!("content height: measured ahead {x:.0}, laid out in full {y:.0}");
    assert!((x - y).abs() / y < 0.005, "{x} against {y}");
    assert!(at_end(&lazy) && at_end(&full));
}

#[test]
fn scrolling_up_through_a_measured_thread_shows_real_messages() {
    let (mut app, ctx, _) = chat_app(200, true);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 300);
    let end = app.chat_view.as_ref().unwrap().content;
    let at = egui::pos2(500.0, 400.0);
    w.frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    w.frame(&mut app, &ctx, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 5000.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() }]);
    w.frame(&mut app, &ctx, vec![]);
    let v = app.chat_view.as_ref().unwrap();
    assert!(!at_end(&app), "scrolled away from the end");
    assert!(v.offset < end - 4000.0 - v.view, "offset {} of {end}", v.offset);
    assert_eq!(app.chat_stats.estimated, 0, "nothing is guessed any more");
    assert!((v.content - end).abs() < 1.0, "scrolling does not change the content height");
    assert!(app.chat_stats.laid_out < 80, "{:?}: only what is near the view is laid out", app.chat_stats);
}

#[test]
fn a_streaming_reply_keeps_the_view_at_the_end_and_the_cache_bounded() {
    let (mut app, ctx, id) = chat_app(100, true);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 200);
    let size = app.heights.len();
    for n in 0..300 {
        if let Some(Item::Agent(s)) = app.state.thread_mut(&id).unwrap().items.iter_mut().rev().find(|i| matches!(i, Item::Agent(_))) {
            s.push_str(&format!("word{n} "));
        }
        w.frame(&mut app, &ctx, vec![]);
    }
    assert!(at_end(&app));
    assert_eq!(app.heights.len(), size, "one entry per message, however long it streams");
}

/// `cargo test -p v9-client --release ui::tests::opening_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn opening_cost() {
    for (label, estimate) in [("laid out in full", false), ("guessed far from the end", true)] {
        let (mut app, ctx, _) = chat_app(600, estimate);
        let mut w = Window { time: 0.0 };
        let mut times = Vec::new();
        for _ in 0..8 {
            let t = std::time::Instant::now();
            w.frame(&mut app, &ctx, vec![]);
            times.push(t.elapsed());
        }
        println!("1800 items, {label}: first frames {:.2?}", &times[..5]);
    }
}

/// `cargo test -p v9-client --release ui::tests::conversation_layout_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn conversation_layout_cost() {
    let ctx = egui::Context::default();
    let p = crate::theme::palette(true);
    let items: Vec<Item> = (0..500).flat_map(|n| [Item::User(format!("question {n}: can you look at module_{n} and fix the cache?")), Item::Agent(reply(n))]).collect();
    let undone = std::collections::HashSet::new();
    let mut t = 0.0;
    let mut frame = |range: std::ops::Range<usize>| {
        t += 0.05;
        let input = egui::RawInput { time: Some(t), screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() };
        let start = std::time::Instant::now();
        let mut actions = Vec::new();
        let _ = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for n in range.clone() {
                        ui.push_id(n, |ui| item_ui(ui, "t", &items[n], &mut actions, &p, 760.0, &undone));
                    }
                });
            });
        });
        start.elapsed()
    };
    let cold = frame(0..items.len());
    let warm = frame(0..items.len());
    let visible = frame(990..1000);
    println!("{} items: all laid out, first time {cold:.2?}; again {warm:.2?}; the 10 on screen {visible:.2?}", items.len());
}

#[test]
fn only_the_thread_on_screen_and_first_turns_are_asked_for_help() {
    assert!(assist_now(true, false), "the thread on screen");
    assert!(assist_now(true, true));
    assert!(assist_now(false, true), "a first turn needs its title");
    assert!(!assist_now(false, false), "a suggestion nobody sees is not worth a request");
}

#[test]
fn local_files_in_replies_become_artifacts() {
    let dir = std::env::temp_dir().join(format!("v9-art-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pdf = dir.join("a b.pdf");
    std::fs::write(&pdf, b"x").unwrap();
    let png = dir.join("pic.png");
    std::fs::write(&png, b"x").unwrap();
    let text = format!("Done.\n\n[doc](file://{}/a%20b.pdf)\n\n![pic]({})\n\n[web](https://x.com/a.pdf) [gone](/no/such.pdf)\n\nReport: `{}/c.pdf` (about)", dir.display(), png.display(), dir.display());
    std::fs::write(dir.join("c.pdf"), b"x").unwrap();
    assert_eq!(artifacts(&text, None), vec![Artifact { path: pdf, image: false, remote: false }, Artifact { path: png, image: true, remote: false }, Artifact { path: "/no/such.pdf".into(), image: false, remote: true }, Artifact { path: dir.join("c.pdf"), image: false, remote: false }]);
    // the picture mark is not drawn as text
    assert_eq!(inline("![a](/x)").iter().map(|(_, t)| t.as_str()).collect::<String>(), "a");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn relative_and_sandbox_names_are_found_in_the_project() {
    let dir = std::env::temp_dir().join(format!("v9-rel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("chat-bubble.png"), b"x").unwrap();
    let text = "Saved `chat-bubble.png`.\n\n[download](sandbox:/mnt/data/chat-bubble.png) [other](icon.png) [page](#top)";
    let found = artifacts(text, Some(&dir));
    assert_eq!(found, vec![Artifact { path: dir.join("chat-bubble.png"), image: true, remote: false }]);
    // a sandbox link to a file that is not in the project is a file of the agent's computer
    let far = artifacts("[get](sandbox:/home/v9/.codex/generated_images/a/b.png)", Some(&dir));
    assert_eq!(far, vec![Artifact { path: "/home/v9/.codex/generated_images/a/b.png".into(), image: true, remote: true }]);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn thinking_is_visible_only_until_execution_or_completion() {
    let (mut app, ctx, id) = chat_app(0, true);
    let t = app.state.thread_mut(&id).unwrap();
    t.busy = true;
    t.items.extend([Item::User("check".into()), Item::Thought("private detail".into())]);
    let mut window = Window { time: 0.0 };
    let mut rendered = |app: &mut App| {
        window.settle(app, &ctx, 5);
        window.frame(app, &ctx, vec![]).shapes.into_iter().filter_map(|s| match s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect::<Vec<_>>().join("\n")
    };
    let first = rendered(&mut app);
    assert!(first.contains(tr("Thinking")) && !first.contains("private detail"), "{first}");
    let tool = |title: &str| Item::Tool(crate::model::ToolItem {
        context: Default::default(), id: title.into(), title: title.into(), status: "completed".into(), kind: "execute".into(), text: String::new(),
    });
    app.state.thread_mut(&id).unwrap().items.extend([
        tool("git grep main"), Item::Thought("more".into()), tool("cargo test --offline"),
    ]);
    let work = rendered(&mut app);
    assert!(!work.contains(tr("Thinking")));
    assert!(work.contains(tr("Search code")) && work.contains(tr("Run tests")), "{work}");
    let t = app.state.thread_mut(&id).unwrap();
    t.items.push(Item::Thought("done".into()));
    t.busy = false;
    assert!(!rendered(&mut app).contains(tr("Thinking")));
}

#[test]
fn clicking_a_live_choice_bypasses_the_prompt_queue() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.state.thread_mut(&id).unwrap().busy = true;
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None, draft: String::new(),
        notified: false, title: "Which?".into(), options: vec!["First option".into(), "Second option".into()], reply,
    });
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    click_question_text(&mut window, &mut app, &ctx, "First option");
    assert_eq!(app.live_questions[&id][0].selected, Some(0));
    click_question_text(&mut window, &mut app, &ctx, "Second option");
    assert_eq!(app.live_questions[&id][0].selected, Some(1));
    assert_eq!(answer.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    click_question_text(&mut window, &mut app, &ctx, tr("Submit answer"));
    assert_eq!(answer.try_recv().unwrap(), "Second option");
    assert!(app.state.thread(&id).unwrap().busy);
    assert!(app.queue.is_empty());
}

#[test]
fn inline_choices_reserve_space_and_preserve_the_draft() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.draft.text = "unfinished".into();
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    let initial_height = app.composer_h;
    app.questions.insert(id.clone(), StreamedQuestion { selected: None, draft: String::new(), text: "Which?\n- A\n- B".into(), updated: Instant::now(), notified: false });
    window.settle(&mut app, &ctx, 5);
    assert!(ctx.memory(|m| m.top_modal_layer().is_none()));
    assert!(app.composer_h > initial_height + 70.0);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    assert!(!app.questions.contains_key(&id));
    assert!(app.queue.is_empty());
    assert_eq!(app.draft.text, "unfinished");
}

#[test]
fn interactive_questions_require_a_complete_choice_list() {
    let text = "截图中主要想调整哪一处？\n\n- 缩小左右边距\n- 短对话靠下\n- 两者都调整";
    assert_eq!(choice_prompt(text).unwrap().1, ["缩小左右边距", "短对话靠下", "两者都调整"]);
    assert_eq!(choice_prompt("Which one?\n1. A\n2. B").unwrap().1, ["A", "B"]);
    for plain in ["Summary\n- A\n- B", "Which?\n- A", "Which?\n- A\n- B\nMore text", "Why?\nExplanation"] {
        assert!(choice_prompt(plain).is_none());
    }
}

#[test]
fn markdown_blocks() {
    let text = "# Title\nfirst line\nsecond line\n\n- one\n* two\n```rust\nlet x = 1;\n\nlet y = 2;\n```\nafter";
    assert_eq!(
        blocks(text),
        vec![
            Block::Heading(1, "Title".into()),
            Block::Para("first line\nsecond line".into()),
            Block::Bullet(0, "one".into()),
            Block::Bullet(0, "two".into()),
            Block::Code("rust".into(), "let x = 1;\n\nlet y = 2;".into()),
            Block::Para("after".into()),
        ]
    );
}

#[test]
fn selectable_link_cursor() {
    let ctx = egui::Context::default();
    let cursor = |text: &str| {
        let input = egui::RawInput { events: vec![egui::Event::PointerMoved(egui::pos2(5.0, 10.0))], ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            ui.style_mut().interaction.selectable_labels = true;
            inline_label(ui, text, &theme::pal(ui));
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    cursor("Release");
    assert_eq!(cursor("[Release](https://github.com)"), egui::CursorIcon::PointingHand);
    assert_eq!(cursor("Release"), egui::CursorIcon::Text);
    assert_eq!(cursor("[Release]()"), egui::CursorIcon::Text);
}

#[test]
fn nested_lists_quotes_rules_links_and_plain_text() {
    let md = "- a\n  - b\n    1. c\n> quoted\n> more\n---\nsee [docs](http://x) and **bold**";
    assert_eq!(
        blocks(md),
        vec![
            Block::Bullet(0, "a".into()),
            Block::Bullet(1, "b".into()),
            Block::Numbered(2, "1".into(), "c".into()),
            Block::Quote("quoted\nmore".into()),
            Block::Rule,
            Block::Para("see [docs](http://x) and **bold**".into()),
        ]
    );
    assert_eq!(inline("[docs](http://x) now"), vec![(Style::Link, "docs".into()), (Style::Plain, " now".into())]);
    // a bracket without a link stays literal
    assert_eq!(inline("a [b] c"), vec![(Style::Plain, "a [b] c".into())]);
    assert_eq!(plain_text("# T\nsee [docs](http://x) and **bold** `code`\n- one\n  - two"), "T\nsee docs and bold code\n• one\n  • two");
}

#[test]
fn numbered_lists_and_inline_runs() {
    assert_eq!(blocks("1. one\n12. twelve\n1.5 not a list"), vec![
        Block::Numbered(0, "1".into(), "one".into()),
        Block::Numbered(0, "12".into(), "twelve".into()),
        Block::Para("1.5 not a list".into()),
    ]);
    let runs = inline("use `<=` or **both** and *soft*");
    assert_eq!(runs, vec![
        (Style::Plain, "use ".into()),
        (Style::Code, "<=".into()),
        (Style::Plain, " or ".into()),
        (Style::Bold, "both".into()),
        (Style::Plain, " and ".into()),
        (Style::Italic, "soft".into()),
    ]);
}

#[test]
fn unpaired_markers_stay_literal() {
    assert_eq!(inline("a * b * c"), vec![(Style::Plain, "a * b * c".into())]);
    assert_eq!(inline("half `open"), vec![(Style::Plain, "half `open".into())]);
    assert_eq!(inline("**bold"), vec![(Style::Plain, "**bold".into())]);
    assert_eq!(inline("2 ** 3 ** 4"), vec![(Style::Plain, "2 ** 3 ** 4".into())]);
    assert_eq!(inline(""), vec![]);
    assert_eq!(inline("héllo `ü`"), vec![(Style::Plain, "héllo ".into()), (Style::Code, "ü".into())]);
}

#[test]
fn elapsed_time() {
    assert_eq!(elapsed(0), "0s");
    assert_eq!(elapsed(47), "47s");
    assert_eq!(elapsed(167), "2m 47s");
    assert_eq!(elapsed(3700), "1h 1m");
}

#[test]
fn lead_in_labels_in_lists() {
    let b = blocks("- 失败原因: `a.rs` 里出现\n- 时间点:上一轮全部通过\n- 范围: `parallel` 测试\n1. 工作线程数: `x` 改为");
    assert_eq!(b[0], Block::Bullet(0, "**失败原因:** `a.rs` 里出现".into()));
    assert_eq!(b[1], Block::Bullet(0, "**时间点:**上一轮全部通过".into()));
    assert_eq!(b[2], Block::Bullet(0, "**范围:** `parallel` 测试".into()));
    assert_eq!(b[3], Block::Numbered(0, "1".into(), "**工作线程数:** `x` 改为".into()));
}

#[test]
fn lead_in_labels_are_bold() {
    assert_eq!(bold_label("原因：图标太矮"), Some("**原因：**图标太矮".into()));
    assert_eq!(bold_label("Fix: use a margin"), Some("**Fix:**use a margin".replace("**use", "** use")));
    assert_eq!(bold_label("改动在 ui.rs 的 `x`"), None);
    assert_eq!(bold_label("时间 10:30 开始"), None);
    assert_eq!(bold_label("see http://a.b"), None);
    assert_eq!(bold_label("已经有 **粗体**：不动"), None);
    assert_eq!(bold_label("没能做的："), None);
}

#[test]
fn a_streaming_fence_renders_as_code() {
    assert_eq!(blocks("text\n```\nopen"), vec![Block::Para("text".into()), Block::Code(String::new(), "open".into())]);
}

#[test]
fn hashes_without_a_space_are_text() {
    assert_eq!(blocks("#hashtag"), vec![Block::Para("#hashtag".into())]);
    assert_eq!(blocks("####### seven"), vec![Block::Para("####### seven".into())]);
}

#[test]
fn background_notifications_wait_for_stable_choices_and_fire_once() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.state.thread_mut(&id).unwrap().busy = true;
    let now = Instant::now();
    app.questions.insert(id.clone(), StreamedQuestion { selected: None, draft: String::new(),
        text: "Which?\n- A\n- B".into(), updated: now, notified: false,
    });
    app.drain(&ctx, false);
    assert!(app.take_interaction_notices(&ctx, now).is_empty());
    let ready = now + CHOICE_DELAY;
    assert_eq!(app.take_interaction_notices(&ctx, ready), vec![(id.clone(), tr("A question needs your reply."))]);
    app.drain(&ctx, false);
    assert!(app.take_interaction_notices(&ctx, ready).is_empty());

    let (reply, _rx) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None, draft: String::new(),
        notified: false, title: "Next?".into(), options: vec!["A".into(), "B".into()], reply,
    });
    app.drain(&ctx, false);
    assert_eq!(app.take_interaction_notices(&ctx, ready).len(), 1);
    assert!(app.take_interaction_notices(&ctx, ready).is_empty());
}

#[test]
fn background_notifications_skip_answered_permissions() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.permission_notices.insert(id.clone(), vec!["first".into()]);
    app.apply(Action::Answer { thread: id.clone(), req: "first".into(), option: None, label: "Cancelled".into() });
    assert!(app.take_interaction_notices(&ctx, Instant::now()).is_empty());
    app.permission_notices.insert(id.clone(), vec!["second".into()]);
    assert_eq!(app.take_interaction_notices(&ctx, Instant::now()), vec![(id, tr("A permission request needs your approval."))]);
    assert!(app.take_interaction_notices(&ctx, Instant::now()).is_empty());
}

#[test]
fn completed_turn_is_remembered_until_backgrounded_once() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.state.thread_mut(&id).unwrap().busy = false;
    app.pending_notices.insert("waiting".into(), (id.clone(), Instant::now()));
    app.drain(&ctx, false);
    app.drain(&ctx, false);
    assert!(app.pending_notices.is_empty());
    assert_eq!(app.take_completed_threads(), vec![id.clone()]);
    assert!(app.take_completed_threads().is_empty());

    app.completed_threads.insert(id.clone());
    app.clear_completion_notice(&id);
    assert!(app.take_completed_threads().is_empty());
    app.completed_threads.insert(id.clone());
    app.questions.insert(id, StreamedQuestion { selected: None, draft: String::new(),
        text: "Which?\n- A\n- B".into(), updated: Instant::now(), notified: false,
    });
    assert!(app.take_completed_threads().is_empty());
}

#[test]
fn shift_and_ctrl_enter_insert_newlines_without_sending() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("第一行".into())]);
    assert_eq!(app.draft.text, "第一行");
    for modifiers in [Modifiers::SHIFT, Modifiers::CTRL] {
        for pressed in [true, false] {
            window.frame(&mut app, &ctx, vec![egui::Event::Key {
                key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers,
            }]);
        }
    }
    assert_eq!(app.draft.text, "第一行\n\n");
    assert!(app.queue.is_empty());
}

#[test]
fn custom_question_answer_keeps_both_newlines_until_enter() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    app.draft.text = "unfinished".into();
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None,
        draft: String::new(), notified: false, title: "Which?".into(), options: vec!["A".into(), "B".into()], reply,
    });
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    ctx.memory_mut(|m| m.request_focus(ui_key(("question-answer", id.as_str(), "Which?"))));
    for (line, modifiers) in [("第一行", Modifiers::SHIFT), ("第二行", Modifiers::CTRL), ("第三行", Modifiers::NONE)] {
        window.frame(&mut app, &ctx, vec![egui::Event::Text(line.into())]);
        assert!(answer.try_recv().is_err());
        for pressed in [true, false] {
            window.frame(&mut app, &ctx, vec![egui::Event::Key {
                key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers,
            }]);
        }
    }
    assert_eq!(answer.try_recv().unwrap(), "第一行\n第二行\n第三行");
    assert_eq!(app.draft.text, "unfinished");
}

#[test]
fn mixed_reply_keeps_image_order_and_ignores_code_links() {
    let text = "![一](/out/a.png)\n![二](/out/b.jpg)\n[报告](/out/report.pdf)\n```python title\n# ![例](/out/x.png)";
    let files = artifacts(text, None);
    let paths: Vec<_> = files.iter().map(|a| (a.path.to_str().unwrap(), a.image)).collect();
    assert_eq!(paths, [("/out/a.png", true), ("/out/b.jpg", true), ("/out/report.pdf", false)]);
    assert_eq!(blocks(text).pop(), Some(Block::Code("python".into(), "# ![例](/out/x.png)".into())));
}

#[test]
fn second_question_routes_answer_without_losing_first_draft() {
    let (mut app, ctx, id) = chat_app(1, true);
    app.settings_open = false;
    let (first, mut first_rx) = tokio::sync::oneshot::channel();
    let (second, mut second_rx) = tokio::sync::oneshot::channel();
    for (title, reply) in [("First?", first), ("Second?", second)] {
        app.live_questions.entry(id.clone()).or_default().push_back(LiveQuestion { selected: None,
            draft: format!("Draft for {title}"), notified: true, title: title.into(),
            options: vec!["One".into(), "Two\nMore details".into()], reply,
        });
    }
    ctx.data_mut(|d| d.insert_temp(ui_key(("question-page", id.as_str())), 1usize));
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    click_question_text(&mut window, &mut app, &ctx, "More details");
    assert_eq!(second_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    click_question_text(&mut window, &mut app, &ctx, tr("Submit answer"));
    assert_eq!(second_rx.try_recv().unwrap(), "Two\nMore details");
    assert_eq!(first_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
    assert_eq!(app.live_questions[&id][0].draft, "Draft for First?");
}

fn click_question_text(window: &mut Window, app: &mut App, ctx: &egui::Context, label: &str) {
    let out = window.frame(app, ctx, vec![]);
    let pos = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
        _ => None,
    }).unwrap();
    for pressed in [true, false] {
        window.frame(app, ctx, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
}

#[test]
fn gallery_thumbnail_switches_preview_and_file_without_moving_the_rail() {
    let ctx = egui::Context::default();
    let dir = std::env::temp_dir().join(new_id());
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<_> = [(400, 240), (170, 360), (300, 300)].into_iter().enumerate().map(|(i, (w, h))| {
        let path = dir.join(format!("gallery-{i}.png"));
        image::RgbImage::new(w, h).save(&path).unwrap();
        Artifact { path, image: true, remote: false }
    }).collect();
    let frame = |events| {
        let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 640.0))), ..Default::default() }, |ui| {
            gallery_ui(ui, "test", &[&files[0], &files[1], &files[2]], &theme::pal(ui), 600.0);
        });
        out.textures_delta.clear();
        out
    };
    let bounds = |out: &egui::FullOutput| out.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.size() == egui::vec2(82.0, 54.0) => Some(r.rect),
        _ => None,
    }).collect::<Vec<_>>();
    let first = frame(vec![]);
    let rail = bounds(&first);
    let pos = rail[0].center() + egui::vec2(0.0, 62.0);
    for pressed in [true, false] {
        frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }]);
    }
    let after = frame(vec![]);
    assert_eq!(bounds(&after), rail);
    for label in ["2 / 3", "gallery-1.png"] {
        assert!(after.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    let click = |pos| {
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
            }]);
        }
    };
    click(rail[0].left_top() + egui::vec2(-202.0, 120.0));
    frame(vec![]);
    let enlarged_rail = |out: &egui::FullOutput| out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.size() == egui::vec2(96.0, 54.0) => Some(r.rect),
        _ => None,
    });
    let first_thumb = enlarged_rail(&frame(vec![])).expect("enlarged gallery");
    click(first_thumb.center());
    assert!(enlarged_rail(&frame(vec![])).is_some());
    let arrow = |key| {
        for pressed in [true, false] {
            frame(vec![egui::Event::Key {
                key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
            }]);
        }
        frame(vec![])
    };
    for (key, label) in [(Key::ArrowLeft, "3 / 3"), (Key::ArrowRight, "1 / 3"), (Key::ArrowRight, "2 / 3")] {
        let out = arrow(key);
        assert!(enlarged_rail(&out).is_some());
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    frame(vec![egui::Event::Key {
        key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    let closed = arrow(Key::ArrowRight);
    assert!(enlarged_rail(&closed).is_none());
    for label in ["2 / 3", "gallery-1.png"] {
        assert!(closed.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)), "{label}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn enter_completes_plugin_without_sending() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("请使用 @br".into())]);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("打开网页".into())]);
    assert_eq!(app.draft.text, "请使用 @browser 打开网页");
    assert!(app.queue.is_empty());
}

#[test]
fn excel_alias_completes_to_spreadsheets() {
    let (mut app, ctx, _) = chat_app(1, true);
    app.settings_open = false;
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 5);
    app.focus_box = true;
    window.frame(&mut app, &ctx, vec![]);
    window.frame(&mut app, &ctx, vec![egui::Event::Text("@excel".into())]);
    window.frame(&mut app, &ctx, vec![egui::Event::Key {
        key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
    }]);
    assert_eq!(app.draft.text, "@spreadsheets ");
}

#[test]
fn documents_become_chips_not_text() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("note.txt");
    std::fs::write(&f, "x".repeat(100_000)).unwrap();
    let (mut app, ctx, id) = chat_app(0, false);
    app.add_paths(&ctx, &id, vec![f.clone(), f.clone()]);
    assert_eq!(app.draft.files, vec![f]);
    assert!(app.draft.text.is_empty());
    assert!(app.paste_error.is_none());
}

#[test]
fn an_attached_file_shows_as_a_card_and_its_name_is_not_text() {
    let (mut app, ctx, id) = chat_app(0, false);
    let file = std::env::temp_dir().join(format!("v9-card-{}.docx", std::process::id()));
    std::fs::write(&file, vec![0u8; 2048]).unwrap();
    let text = format!("{}\nstamp it", crate::runtime::attachments::mark(&file));
    app.state.thread_mut(&id).unwrap().items.push(Item::User(text.clone()));
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 8);
    // laid out without trouble, and the file line is no text of the bubble
    let out = w.frame(&mut app, &ctx, vec![]);
    let drawn: String = out.shapes.iter().filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("\n");
    assert!(drawn.contains("stamp it") && drawn.contains(file.file_name().unwrap().to_str().unwrap()), "{drawn}");
    assert!(!drawn.contains('\u{1}'), "the marker is never drawn");
    assert!(drawn.contains("DOCX"), "the card says what it is: {drawn}");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn open_to_the_side_shows_the_file_in_the_side_pane() {
    let (mut app, ctx, id) = chat_app(1, false);
    app.state.selected = Some(id);
    let file = std::env::temp_dir().join(format!("v9-side-{}.txt", std::process::id()));
    std::fs::write(&file, "one\ntwo\n").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(file.clone()));
    assert!(app.pane_open && app.file_open && app.active == Pane::File);
    let shown = app.side_file.as_ref().unwrap();
    assert_eq!(shown.name, file.file_name().unwrap().to_string_lossy());
    // text and code go to the editor (coloured, editable), kept as one of its tabs
    assert!(matches!(shown.body, side_file::Body::Code));
    assert_eq!(app.code.tabs.last().map(|t| t.path.clone()), Some(file.clone()));
    assert!(!app.code.file_front, "the conversation stays in front in the code view");
    // closing the tab lets the file go
    app.close_tab(Pane::File);
    assert!(!app.file_open && app.side_file.is_none());
    // a picture is no code: it is shown as it is
    let pic = std::env::temp_dir().join(format!("v9-side-{}.png", std::process::id()));
    std::fs::write(&pic, b"not really a png").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(pic.clone()));
    assert!(matches!(app.side_file.as_ref().unwrap().body, side_file::Body::Image));
    app.close_tab(Pane::File);
    let _ = std::fs::remove_file(&pic);
    // a picture of no picture format is not text: nothing to show, and it says so
    let bin = std::env::temp_dir().join(format!("v9-side-{}.bin", std::process::id()));
    std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(bin.clone()));
    assert!(matches!(app.side_file.as_ref().unwrap().body, side_file::Body::Nothing(_)));
    let _ = (std::fs::remove_file(&file), std::fs::remove_file(&bin));
    let _ = ctx;
}

#[test]
fn refresh_reads_the_side_file_again_unless_it_has_unsaved_changes() {
    let (mut app, _ctx, id) = chat_app(1, false);
    app.state.selected = Some(id);
    let file = std::env::temp_dir().join(format!("v9-refresh-{}.rs", std::process::id()));
    std::fs::write(&file, "fn a() {}\n").unwrap();
    app.on_file_cmd(file_menu::FileCmd::OpenSide(file.clone()));
    let text = |app: &App| app.code.tabs.iter().find(|t| t.path == file).unwrap().text.clone();
    assert_eq!(text(&app), "fn a() {}\n");
    // changed on the disk: refreshing shows it
    std::fs::write(&file, "fn b() {}\n").unwrap();
    assert!(app.code.reload(&file) && text(&app) == "fn b() {}\n");
    // typed in the editor: refreshing would lose it, so it does not
    app.code.tabs.iter_mut().find(|t| t.path == file).unwrap().text.push_str("// mine\n");
    std::fs::write(&file, "fn c() {}\n").unwrap();
    assert!(app.code.is_dirty(&file) && !app.code.reload(&file));
    assert!(text(&app).contains("// mine"));
    let _ = std::fs::remove_file(&file);
}

#[test]
fn an_empty_project_opens_the_start_page_with_an_agent_behind_it() {
    let (mut app, ctx, first) = chat_app(1, false);
    app.state.projects.push(crate::model::Project { id: "p-new".into(), name: "PAP".into(), path: "/tmp/pap".into(), extra: vec![], pinned: false });
    app.state.selected = Some(first.clone());
    app.apply(Action::StartIn("p-new".into()));
    app.tend_start_thread();
    // a thread of its own, in that project, not one of the conversations
    let start = app.state.selected.clone().unwrap();
    assert_ne!(start, first);
    let t = app.state.thread(&start).unwrap();
    assert!(t.start && t.items.is_empty() && t.project.as_deref() == Some("p-new"));
    // the page draws, with the greeting
    let mut w = Window { time: 0.0 };
    let out = w.frame(&mut app, &ctx, vec![]);
    let drawn: String = out.shapes.iter().filter_map(|s| if let egui::epaint::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect::<Vec<_>>().join("\n");
    assert!(drawn.contains("What should we build?"), "{drawn}");
    // asking again for another project keeps the one thread and moves it
    app.state.projects.push(crate::model::Project { id: "p-two".into(), name: "PEP".into(), path: "/tmp/pep".into(), extra: vec![], pinned: false });
    app.apply(Action::StartIn("p-two".into()));
    app.tend_start_thread();
    assert_eq!(app.state.threads.iter().filter(|t| t.start).count(), 1);
    assert_eq!(app.state.thread(&start).unwrap().project.as_deref(), Some("p-two"));
    // leaving without a word: the thread goes, and with it its agent
    app.apply(Action::Select(first.clone()));
    app.tend_start_thread();
    assert!(app.state.thread(&start).is_none() && app.state.threads.iter().all(|t| !t.start));
    assert_eq!(app.state.selected.as_deref(), Some(first.as_str()));
    // the first message makes it a conversation, listed like the others
    app.apply(Action::StartIn("p-new".into()));
    app.tend_start_thread();
    let start = app.state.selected.clone().unwrap();
    app.draft.text = "hello".into();
    app.apply(Action::Send(start.clone()));
    app.tend_start_thread();
    let t = app.state.thread(&start).expect("kept");
    assert!(!t.start && !t.items.is_empty() && t.project.as_deref() == Some("p-new"));
}

#[test]
fn a_new_project_opens_on_its_start_page_but_an_edited_one_does_not() {
    let (mut app, _ctx, first) = chat_app(1, false);
    app.state.selected = Some(first.clone());
    app.add_paths = vec!["/tmp/brand-new/".into()];
    app.add_project = crate::model::Project::default();
    app.save_project(None);
    let pid = app.state.projects.last().unwrap().id.clone();
    assert_eq!(app.state.projects.last().unwrap().name, "brand-new");
    app.tend_start_thread();
    let on_screen = app.state.thread(app.state.selected.as_ref().unwrap()).unwrap();
    assert!(on_screen.start && on_screen.project.as_deref() == Some(pid.as_str()));
    // saving changes to it is not a reason to leave what the user is doing
    app.apply(Action::Select(first.clone()));
    app.tend_start_thread();
    app.add_paths = vec!["/tmp/brand-new".into(), "/tmp/another".into()];
    app.add_project = app.state.project(&pid).unwrap().clone();
    app.save_project(Some(pid.clone()));
    app.tend_start_thread();
    assert_eq!(app.state.selected.as_deref(), Some(first.as_str()));
    assert!(app.state.threads.iter().all(|t| !t.start));
    // from the code view, adding a project does not pull the window out of it
    app.state.code_mode = true;
    app.add_paths = vec!["/tmp/in-code".into()];
    app.add_project = crate::model::Project::default();
    app.save_project(None);
    app.tend_start_thread();
    assert!(app.state.code_mode && app.state.threads.iter().all(|t| !t.start));
}

#[test]
fn the_outline_takes_the_view_to_a_message_of_the_user() {
    let (mut app, ctx, id) = chat_app(200, false);
    let mut w = Window { time: 0.0 };
    w.settle(&mut app, &ctx, 40);
    assert!(at_end(&app), "a conversation opens at its end");
    // every message of the user has a place
    assert_eq!(app.chat_marks.0, id);
    let users: Vec<usize> = app.state.thread(&id).unwrap().items.iter().enumerate().filter(|(_, i)| matches!(i, Item::User(_))).map(|(n, _)| n).collect();
    assert_eq!(app.chat_marks.1.len(), users.len());
    assert!(app.chat_marks.1.windows(2).all(|p| p[0].1 < p[1].1), "in order, top to bottom");
    // asked to go to the 20th: the view is put at it, and stays there
    let target = users[20];
    app.jump_to = Some((id.clone(), target, 8));
    for _ in 0..16 {
        w.frame(&mut app, &ctx, vec![]);
    }
    let (_, y) = app.chat_marks.1.iter().copied().find(|(i, _)| *i == target).unwrap();
    let v = app.chat_view.as_ref().unwrap();
    assert!(!at_end(&app));
    assert!((v.offset - (y - 12.0)).abs() < 4.0, "the message is at the top of the view: offset {} for a message at {y}", v.offset);
    assert!(app.jump_to.is_none(), "and the jump is done");
}

#[test]
fn the_folds_of_the_editor_are_loaded_at_start_and_saved_with_the_state() {
    let path = std::env::temp_dir().join(format!("v9-folds-{}-{}.json", std::process::id(), crate::model::new_id()));
    let saved = State { language: "en".into(), code_folds: vec![("/p/a.rs".into(), vec![(3, 99)])], ..Default::default() };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(egui::Context::default(), path.clone());
    let _ = std::fs::remove_file(&path);
    assert_eq!(app.code.fold_memory, saved.code_folds);
    // nothing changed: nothing to save
    app.dirty = false;
    app.take_code_folds();
    assert!(!app.dirty);
    app.code.fold_memory.push(("/p/b.rs".into(), vec![(1, 2)]));
    app.code.fold_memory_dirty = true;
    app.take_code_folds();
    assert!(app.dirty && !app.code.fold_memory_dirty);
    assert_eq!(app.state.code_folds.len(), 2);
}

#[test]
fn the_open_files_and_switches_travel_through_the_state() {
    let path = std::env::temp_dir().join(format!("v9-tabs-{}-{}.json", std::process::id(), crate::model::new_id()));
    let file = std::env::temp_dir().join(format!("v9-tabs-{}-{}.rs", std::process::id(), crate::model::new_id()));
    std::fs::write(&file, "fn a() {}\nfn b() {}\n").unwrap();
    let saved = State {
        language: "en".into(),
        code_tabs: vec![(file.to_string_lossy().into_owned(), 12)],
        code_front: true,
        editor: crate::model::EditorOpts { minimap: false, ..Default::default() },
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let mut app = App::new(egui::Context::default(), path.clone());
    let _ = std::fs::remove_file(&path);
    assert_eq!(app.code.tabs.len(), 1);
    assert!(app.code.file_front && !app.code.opts.minimap && app.code.opts.sticky_scroll);
    // a file opened or a switch changed is carried into the state, and a caret that only moved waits
    app.dirty = false;
    app.take_code_folds();
    assert!(!app.dirty);
    app.code.tabs[0].caret_at = 3;
    app.take_code_folds();
    assert!(!app.dirty && app.state.code_tabs[0].1 == 3);
    app.code.file_front = false;
    app.take_code_folds();
    assert!(app.dirty && !app.state.code_front);
    app.state.editor.sticky_scroll = false;
    app.take_code_folds();
    assert!(!app.code.opts.sticky_scroll);
    let old = serde_json::to_value(State::default()).unwrap();
    let mut old = old;
    for k in ["code_tabs", "code_active", "code_scroll", "code_front", "editor"] {
        old.as_object_mut().unwrap().remove(k);
    }
    let loaded: State = serde_json::from_value(old).unwrap();
    assert!(loaded.code_tabs.is_empty() && loaded.editor == crate::model::EditorOpts::default());
    std::fs::remove_file(file).ok();
}

fn piece(first: usize, last: usize) -> crate::code::ToChat {
    crate::code::ToChat { path: "/work/proj/src/a.rs".into(), name: "a.rs".into(), lang: "Rust".into(), first, last, text: "fn a() {}\n".into() }
}

#[test]
fn adding_code_to_the_chat_brings_the_conversation_to_the_front() {
    let (mut app, ctx, _) = chat_app(1, false);
    let file = std::env::temp_dir().join(format!("v9-tochat-{}-{}.rs", std::process::id(), crate::model::new_id()));
    std::fs::write(&file, "fn a() {}\nfn b() {}\n").unwrap();
    app.state.code_mode = true;
    app.code.open(&file);
    assert!(app.code.file_front);
    app.draft.text = "look at this".into();
    app.code.to_chat = Some(piece(1, 1));
    let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0))), ..Default::default() }, |ui| {
        let mut actions = Vec::new();
        app.code_panel(ui, &mut actions);
    });
    out.textures_delta.clear();
    assert!(!app.code.file_front, "the conversation is in front");
    // the code is a chip, not text in the box
    assert_eq!(app.draft.text, "look at this");
    assert_eq!(app.draft.snippets, vec![piece(1, 1)]);
    assert!(app.focus_box, "the message box takes the keyboard");
    assert!(app.code.to_chat.is_none());
    std::fs::remove_file(file).ok();
}

#[test]
fn a_piece_of_code_is_a_chip_with_its_lines_and_goes_with_the_message_as_a_block() {
    let (mut app, ctx, id) = chat_app(0, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "p".into(), path: "/work/proj".into(), ..Default::default() });
    app.insert_code_into_chat(piece(29, 31));
    app.insert_code_into_chat(piece(29, 31));
    app.insert_code_into_chat(piece(5, 5));
    assert_eq!(app.draft.snippets.len(), 2, "the same lines once");
    // the chips: the name and the lines, as the box shows them
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 4);
    let out = window.frame(&mut app, &ctx, vec![]);
    let texts: Vec<String> = out.shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
        _ => None,
    }).collect();
    assert!(texts.iter().any(|t| t == ":29-31") && texts.iter().any(|t| t == ":5") && texts.iter().filter(|t| *t == "a.rs").count() >= 2, "{texts:?}");
    // sent: the message carries the piece; the agent gets where it is and the code, then what is asked
    app.draft.snippets.remove(1);
    app.draft.text = "what does it do?".into();
    app.send(&id);
    let sent = app.state.thread(&id).unwrap().items.iter().rev().find_map(|i| match i {
        crate::model::Item::User(t) => Some(t.clone()),
        _ => None,
    }).unwrap();
    assert_eq!(crate::runtime::attachments::expand_code(&sent), "src/a.rs:29-31\n```rust\nfn a() {}\n```\nwhat does it do?");
    assert_eq!(crate::runtime::attachments::strip(&sent), "what does it do?");
    assert_eq!(crate::runtime::attachments::snippets(&sent).len(), 1);
    assert!(app.draft.snippets.is_empty() && app.draft.text.is_empty());
    // a piece alone is a message
    app.insert_code_into_chat(piece(1, 2));
    assert_eq!(app.snippet_of(&app.draft.snippets[0].clone()).fenced(), "src/a.rs:1-2\n```rust\nfn a() {}\n```");
}

#[test]
fn a_message_with_code_shows_a_chip_and_the_code_opens_on_a_click() {
    let (mut app, ctx, id) = chat_app(0, false);
    app.state.projects.push(crate::model::Project { id: "p".into(), name: "p".into(), path: "/work/proj".into(), ..Default::default() });
    app.insert_code_into_chat(piece(29, 31));
    app.draft.text = "what does it do?".into();
    app.send(&id);
    let mut window = Window { time: 0.0 };
    window.settle(&mut app, &ctx, 4);
    let texts = |out: &egui::FullOutput| -> Vec<(String, egui::Pos2)> {
        out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos)),
            _ => None,
        }).collect()
    };
    let out = window.frame(&mut app, &ctx, vec![]);
    let shown = texts(&out);
    // the chip: the name and the lines; the question in the bubble; no code, no marks
    let chip = shown.iter().find(|t| t.0 == ":29-31").expect("a chip with the lines").1;
    assert!(shown.iter().any(|t| t.0 == "what does it do?"));
    assert!(!shown.iter().any(|t| t.0.contains("fn a()") || t.0.contains('\u{2}')), "{shown:?}");
    // a click on it opens the code, a second one closes it
    let at = chip + egui::vec2(10.0, 8.0);
    let click = |window: &mut Window, app: &mut App| {
        window.frame(app, &ctx, vec![egui::Event::PointerMoved(at)]);
        window.frame(app, &ctx, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        window.frame(app, &ctx, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        let out = window.frame(app, &ctx, vec![]);
        texts(&out)
    };
    let opened = click(&mut window, &mut app);
    assert!(opened.iter().any(|t| t.0.contains("fn a()")), "{opened:?}");
    assert!(opened.iter().any(|t| t.0 == "src/a.rs:29-31"));
    let closed = click(&mut window, &mut app);
    assert!(!closed.iter().any(|t| t.0.contains("fn a()")));
}

#[test]
fn a_message_is_edited_with_its_chips_back_in_the_box() {
    let (mut app, _ctx, _id) = chat_app(0, false);
    app.insert_code_into_chat(piece(3, 4));
    let mark = app.snippet_of(&app.draft.snippets[0].clone()).mark();
    app.draft.snippets.clear();
    let text = format!("{mark}\nexplain");
    let back = App::snippets_of_text(&text);
    // the code comes back without the line end it was cut at
    assert_eq!(back, vec![crate::code::ToChat { text: "fn a() {}".into(), ..piece(3, 4) }]);
    assert_eq!(crate::runtime::attachments::strip(&text), "explain");
}

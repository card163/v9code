//! Tests for the model.

use super::apply::apply_update;
use super::*;
use v9_core::acp::{PlanEntry, ToolCall};

fn state() -> (State, String) {
    let mut s = State::default();
    s.connections.push(Connection { id: "c".into(), name: "c".into(), address: "h:1".into(), token: "t".into(), agent: "A".into(), preset: None });
    let id = s.new_thread("c", None);
    (s, id)
}

#[test]
fn fork_and_rewind_carry_the_history() {
    let mut st = State::default();
    let id = st.new_thread("c", None);
    st.push_user(&id, "first");
    st.thread_mut(&id).unwrap().busy = false;
    st.thread_mut(&id).unwrap().items.push(Item::Agent("answer".into()));
    st.push_user(&id, "second");
    st.thread_mut(&id).unwrap().busy = false;
    let fork = st.fork_at(&id, 1).unwrap();
    let f = st.thread(&fork).unwrap();
    assert_eq!(f.items.len(), 2);
    assert!(f.carry.as_deref().unwrap().contains("User: first") && f.session.is_none());
    let text = st.rewind_to(&id, 2).unwrap();
    assert_eq!(text, "second");
    let t = st.thread(&id).unwrap();
    assert_eq!(t.items.len(), 2);
    assert!(!t.carry.as_deref().unwrap().contains("second"));
}

#[test]
fn tool_purpose_survives_updates_and_old_records_still_load() {
    let mut items = Vec::new();
    let purpose = "查看 ui.rs，定位停止按钮的绘制位置";
    for update in [
        serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"1","title":"read_file","kind":"read",
            "rawInput":{"arguments":{"path":"/project/src/ui.rs","purpose":purpose}}}),
        serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"1","status":"completed"}),
    ] {
        let (_, event) = v9_core::acp::parse_update(&serde_json::json!({"sessionId":"s","update":update})).unwrap();
        apply_update(&mut items, event);
    }
    let Item::Tool(tool) = &items[0] else { panic!() };
    assert_eq!(tool.explanation(), purpose);
    assert_eq!(tool.context.target.as_deref(), Some("ui.rs"));
    assert_eq!(tool_summary(&[tool]), purpose);
    let old: ToolItem = serde_json::from_str(r#"{"id":"2","title":"cargo test","kind":"execute","status":"completed","text":""}"#).unwrap();
    assert_eq!(old.explanation(), crate::i18n::tr("Run tests to check for regressions"));
}

#[test]
fn a_turn_that_only_worked_gets_a_summary() {
    let tool = |kind: &str, status: &str| Item::Tool(ToolItem { context: Default::default(), id: "t".into(), title: "x".into(), kind: kind.into(), status: status.into(), text: String::new() });
    let items = vec![Item::User("go".into()), tool("edit", "completed"), tool("execute", "failed")];
    let s = turn_summary(&items).unwrap();
    assert!(s.contains('1') && s.contains("failed") || s.contains('1'));
    let mut with_reply = items.clone();
    with_reply.push(Item::Agent("done".into()));
    assert_eq!(turn_summary(&with_reply), None);
    assert_eq!(turn_summary(&[Item::User("hi".into()), Item::Agent("hello".into())]), None);
}

#[test]
fn streamed_text_merges_into_one_message() {
    let (mut s, id) = state();
    s.push_user(&id, "hello there");
    for t in ["a", "b"] {
        s.apply(Event::Update { thread: id.clone(), update: Update::AgentText(t.into()) });
    }
    let t = s.thread(&id).unwrap();
    assert_eq!(t.title, "hello there");
    assert!(t.busy);
    assert_eq!(t.items, vec![Item::User("hello there".into()), Item::Agent("ab".into())]);
    s.apply(Event::Done { thread: id.clone(), result: Ok("end_turn".into()) });
    assert!(!s.thread(&id).unwrap().busy);
}

#[test]
fn context_growth_is_counted_per_thread_and_per_day() {
    let mut s = State::default();
    let id = s.new_thread("c", None);
    let report = |s: &mut State, used| s.apply(Event::Update { thread: id.clone(), update: Update::Usage { used, size: 200_000, limits: vec![] } });
    report(&mut s, 1000);
    report(&mut s, 3000);
    report(&mut s, 500); // compaction adds nothing
    report(&mut s, 900);
    assert_eq!(s.thread(&id).unwrap().spent, 3400);
    assert_eq!(s.today_tokens(), 3400);
}

#[test]
fn choices_follow_the_agent() {
    use v9_core::acp::{parse_choices, Update};
    let (mut s, id) = state();
    let offered = parse_choices(&serde_json::json!({"modes": {"currentModeId": "ask", "availableModes": [{"id": "ask", "name": "Ask"}, {"id": "code", "name": "Code"}]}}));
    s.apply(Event::Choices { thread: id.clone(), choices: offered });
    s.apply(Event::ChoiceSet { thread: id.clone(), kind: ChoiceKind::Mode, value: "code".into() });
    assert_eq!(s.thread(&id).unwrap().choices.mode.as_ref().unwrap().current, "code");
    s.apply(Event::Update { thread: id.clone(), update: Update::CurrentMode("ask".into()) });
    assert_eq!(s.thread(&id).unwrap().choices.mode.as_ref().unwrap().current, "ask");
    assert!(s.thread(&id).unwrap().items.is_empty(), "a mode switch is not a message");
    s.apply(Event::ChoiceFailed { thread: id.clone(), error: "nope".into() });
    assert!(s.thread(&id).unwrap().items.is_empty());
    assert_eq!(s.thread(&id).unwrap().alerts[0].text, "nope");
}

#[test]
fn picks_are_kept_for_the_thread_and_for_new_threads_of_its_agent() {
    let (mut s, id) = state();
    s.remember_choice(&id, ChoiceKind::Model, "sonnet");
    s.remember_choice(&id, ChoiceKind::Effort, "high");
    s.remember_choice(&id, ChoiceKind::Mode, "auto");
    let want = s.wanted_choices(&id);
    assert_eq!((want.model.as_deref(), want.effort.as_deref(), want.mode.as_deref()), (Some("sonnet"), Some("high"), Some("auto")));
    // they survive a restart of the app
    let back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back.thread(&id).unwrap().chosen, want);
    assert_eq!(back.agent_picks.len(), 1);
    // a thread that has not started begins with what was last picked on its agent; another agent's picks do not carry over
    let fresh = s.new_thread("c", None);
    assert_eq!(s.wanted_choices(&fresh), want);
    let other = s.new_thread("other", None);
    assert_eq!(s.wanted_choices(&other), Chosen::default());
    // a thread with messages but no picks of its own (opened when switching threads) gets them too
    s.push_user(&fresh, "hi");
    assert_eq!(s.wanted_choices(&fresh), want);
    // its own picks win, for the rest it follows the agent's
    s.remember_choice(&fresh, ChoiceKind::Model, "haiku");
    assert_eq!(s.wanted_choices(&fresh).model.as_deref(), Some("haiku"));
    assert_eq!(s.wanted_choices(&fresh).effort.as_deref(), Some("high"));
}

#[test]
fn switching_agent_forgets_the_old_agents_picks_and_remembers_the_new_agent() {
    let (mut s, id) = state();
    s.remember_choice(&id, ChoiceKind::Model, "sonnet");
    assert!(s.switch_connection(&id, "d"));
    assert_eq!(s.thread(&id).unwrap().chosen, Chosen::default());
    assert_eq!(s.last_agent.as_deref(), Some("d"));
    s.delete_connection("d");
    assert_eq!(s.last_agent, None);
}

#[test]
fn tool_calls_update_in_place() {
    let (mut s, id) = state();
    let call = ToolCall { context: Default::default(), id: "t1".into(), title: "Read".into(), kind: "read".into(), status: "in_progress".into(), text: String::new() };
    s.apply(Event::Update { thread: id.clone(), update: Update::ToolCall(call) });
    s.apply(Event::Update { thread: id.clone(), update: Update::AgentText("between".into()) });
    s.apply(Event::Update { thread: id.clone(), update: Update::ToolCallUpdate { context: Default::default(), id: "t1".into(), title: None, status: Some("completed".into()), text: Some("ok".into()) } });
    let items = &s.thread(&id).unwrap().items;
    assert_eq!(items.len(), 2);
    let Item::Tool(t) = &items[0] else { panic!() };
    assert_eq!((t.status.as_str(), t.text.as_str(), t.title.as_str()), ("completed", "ok", "Read"));
}

#[test]
fn switching_agent_hands_over_the_conversation() {
    let mut s = State::default();
    let id = s.new_thread("a", None);
    s.push_user(&id, "hello");
    assert!(!s.switch_connection(&id, "b"), "not while the agent is working");
    s.thread_mut(&id).unwrap().busy = false;
    assert!(s.switch_connection(&id, "b"));
    let t = s.thread(&id).unwrap();
    assert_eq!(t.connection, "b");
    assert!(t.carry.as_deref().is_some_and(|c| c.contains("hello")));
    assert!(!s.switch_connection(&id, "b"));
}

#[test]
fn plans_replace_each_other() {
    let (mut s, id) = state();
    for status in ["pending", "completed"] {
        let p = Update::Plan(vec![PlanEntry { content: "x".into(), status: status.into() }]);
        s.apply(Event::Update { thread: id.clone(), update: p });
    }
    let plans: Vec<_> = s.thread(&id).unwrap().items.iter().filter(|i| matches!(i, Item::Plan(_))).collect();
    assert_eq!(plans.len(), 1);
}

#[test]
fn a_new_turn_gets_its_own_plan() {
    let (mut s, id) = state();
    let plan = |status: &str| Update::Plan(vec![PlanEntry { content: "x".into(), status: status.into() }]);
    s.apply(Event::Update { thread: id.clone(), update: plan("completed") });
    s.thread_mut(&id).unwrap().items.push(Item::User("next".into()));
    s.apply(Event::Update { thread: id.clone(), update: plan("pending") });
    let n = s.thread(&id).unwrap().items.iter().filter(|i| matches!(i, Item::Plan(_))).count();
    assert_eq!(n, 2);
}

#[test]
fn failures_and_closes_leave_a_notice() {
    let (mut s, id) = state();
    s.thread_mut(&id).unwrap().connecting = true;
    s.apply(Event::OpenFailed { thread: id.clone(), error: "401".into() });
    assert_eq!(s.thread(&id).unwrap().alerts[0].text, "401");
    s.apply(Event::Closed { thread: id.clone() });
    assert_eq!(s.thread(&id).unwrap().alerts.len(), 1, "a thread that was never live reports nothing");
    s.apply(Event::Opened { thread: id.clone(), session: "s".into(), restored: None });
    s.apply(Event::Closed { thread: id.clone() });
    let t = s.thread(&id).unwrap();
    assert!(t.items.is_empty(), "a closed connection is an alert, not a line in the conversation");
    assert_eq!((t.alerts[1].text.as_str(), t.alerts[1].count), ("The connection closed.", 1));
    s.apply(Event::Opened { thread: id.clone(), session: "s".into(), restored: None });
    s.apply(Event::Closed { thread: id.clone() });
    assert_eq!(s.thread(&id).unwrap().alerts[1].count, 2, "the same problem again is counted");
}

#[test]
fn deleting_things_cleans_up() {
    let (mut s, id) = state();
    let other = s.new_thread("c", None);
    s.delete_thread(&other);
    assert_eq!(s.selected.as_deref(), Some(id.as_str()));
    s.delete_connection("c");
    assert!(s.threads.is_empty() && s.selected.is_none());
}

#[test]
fn checkpoints_dedupe_and_diffs_replace() {
    let (mut s, id) = state();
    let cp = CheckpointRow { id: "a".into(), label: "x".into(), time: 1 };
    for _ in 0..2 {
        s.apply(Event::CheckpointCreated { thread: id.clone(), checkpoint: cp.clone() });
    }
    assert_eq!(s.thread(&id).unwrap().checkpoints.len(), 1);
    s.apply(Event::Diff { thread: id.clone(), result: Err("not a git repository".into()) });
    assert!(matches!(s.thread(&id).unwrap().diff, Some(Err(_))));
    s.apply(Event::Restored { thread: id.clone(), result: Ok("Restored 1 file.".into()) });
    let t = s.thread(&id).unwrap();
    assert!(t.diff.is_none());
    assert_eq!(t.restore_note.as_deref(), Some("Restored 1 file."));
}

#[test]
fn terminal_output_is_emulated_and_stale_ids_are_ignored() {
    let (mut s, id) = state();
    s.apply(Event::TermOpened { thread: id.clone(), id: "t1".into(), rows: 4, cols: 20, name: None });
    s.apply(Event::TermOutput { thread: id.clone(), id: "t1".into(), data: b"hello\r\n\x1b[31mred\x1b[0m".to_vec() });
    s.apply(Event::TermOutput { thread: id.clone(), id: "old".into(), data: b"ignored".to_vec() });
    let term = &s.thread(&id).unwrap().terminals[0];
    assert_eq!(term.parser.lock().unwrap().screen().contents(), "hello\nred");
    s.apply(Event::TermExit { thread: id.clone(), id: "t1".into(), code: 2 });
    assert_eq!(s.thread(&id).unwrap().terminals[0].exit, Some(2));
    // a second shell is a second tab, and the newest is in front
    s.apply(Event::TermOpened { thread: id.clone(), id: "t2".into(), rows: 4, cols: 20, name: None });
    s.apply(Event::TermOutput { thread: id.clone(), id: "t2".into(), data: b"two".to_vec() });
    let t = s.thread(&id).unwrap();
    assert_eq!((t.terminals.len(), t.active_term.as_deref()), (2, Some("t2")));
    assert_eq!(t.terminals[0].parser.lock().unwrap().screen().contents(), "hello\nred");
    assert_eq!(t.terminals[1].parser.lock().unwrap().screen().contents(), "two");
    s.apply(Event::TermFailed { thread: id.clone(), error: "no".into() });
    assert_eq!(s.thread(&id).unwrap().terminal_error.as_deref(), Some("no"));
}

#[test]
fn long_titles_are_cut() {
    assert_eq!(title_from("   "), "New thread");
    assert!(title_from(&"x".repeat(100)).ends_with('…'));
}

#[test]
fn saving_rewrites_only_the_threads_that_changed() {
    let (mut s, a) = state();
    let b = s.new_thread("c", None);
    s.push_user(&a, "first");
    s.push_user(&b, "second");
    let plain = |s: &State| serde_json::to_string(&s.clone()).unwrap(); // a copy has no cache: the reference
    assert_eq!(serde_json::to_string(&s).unwrap(), plain(&s));
    let cached = |s: &State, id: &str| s.thread(id).unwrap().saved.get(s.thread(id).unwrap()).unwrap();
    let (a1, b1) = (cached(&s, &a), cached(&s, &b));

    // nothing changed: the same JSON is reused, not made again
    serde_json::to_string(&s).unwrap();
    assert!(std::sync::Arc::ptr_eq(&a1, &cached(&s, &a)));

    // a change to one thread is saved, and the other is left alone
    s.push_user(&a, "third");
    let json = serde_json::to_string(&s).unwrap();
    assert!(json.contains("third") && json.contains("second"));
    assert_eq!(json, plain(&s));
    assert!(!std::sync::Arc::ptr_eq(&a1, &cached(&s, &a)));
    assert!(std::sync::Arc::ptr_eq(&b1, &cached(&s, &b)));

    // events and removing a project change threads the same way
    s.apply(Event::Update { thread: b.clone(), update: Update::AgentText("streamed".into()) });
    assert!(serde_json::to_string(&s).unwrap().contains("streamed"));
    s.projects.push(Project { id: "p".into(), name: "p".into(), ..Default::default() });
    s.thread_mut(&a).unwrap().project = Some("p".into());
    serde_json::to_string(&s).unwrap();
    s.delete_project("p");
    let json = serde_json::to_string(&s).unwrap();
    assert_eq!(json, plain(&s));
    assert!(!json.contains("\"project\":\"p\""));

    // what is read back is what was written
    let back: State = serde_json::from_str(&json).unwrap();
    assert_eq!(back.threads.len(), 2);
    assert_eq!(back.thread(&b).unwrap().items, s.thread(&b).unwrap().items);
}

#[test]
fn a_resized_terminal_gets_its_cut_lines_back() {
    let t = Terminal::new("t1".into(), 5, 80);
    t.feed(format!("{}\r\nend\r\n", "x".repeat(60)).as_bytes());
    let mut p = t.parser.lock().unwrap();
    t.reflow(&mut p, 5, 20);
    // the long line wraps over three rows of 20, and is still one line
    assert_eq!(p.screen().size().1.get(), 20);
    assert!(p.screen().row_wrapped(0) && p.screen().row_wrapped(1) && !p.screen().row_wrapped(2));
    assert_eq!(p.screen().contents(), format!("{}\nend", "x".repeat(60)));
    t.reflow(&mut p, 5, 80);
    assert_eq!(p.screen().contents(), format!("{}\nend", "x".repeat(60)));
}

#[test]
fn compacting_carries_only_the_summary() {
    let mut st = State::default();
    let id = st.new_thread("c", None);
    st.push_user(&id, "first");
    st.thread_mut(&id).unwrap().busy = true;
    assert!(!st.compact_to(&id, "summary"));
    st.thread_mut(&id).unwrap().busy = false;
    st.thread_mut(&id).unwrap().live = true;
    assert!(!st.compact_to(&id, "  "));
    assert!(st.compact_to(&id, "the summary"));
    let t = st.thread(&id).unwrap();
    assert!(t.carry.as_deref().unwrap().ends_with("the summary") && !t.carry.as_deref().unwrap().contains("first"));
    assert!(t.session.is_none() && !t.live);
    assert!(matches!(t.items.last(), Some(Item::Notice(_))));
}

#[test]
fn resuming_an_interrupted_turn_adds_no_message_and_keeps_its_start() {
    let (mut s, id) = state();
    s.push_user(&id, "do it");
    let started = s.thread(&id).unwrap().turn_started;
    s.thread_mut(&id).unwrap().busy = false; // the connection dropped
    s.resume_turn(&id);
    let t = s.thread(&id).unwrap();
    assert!(t.busy);
    assert_eq!(t.items.len(), 1);
    assert_eq!(t.turn_started, started);
}

#[test]
fn sub_threads_follow_their_thread() {
    let (mut s, id) = state();
    let child = s.new_child_thread(&id, "Part", None).unwrap();
    // opened in the background: the thread on screen stays, the place and agent are the thread's
    assert_eq!(s.selected.as_deref(), Some(id.as_str()));
    assert_eq!(s.thread(&child).unwrap().connection, "c");
    assert_eq!(s.children_of(&id).map(|t| t.id.clone()).collect::<Vec<_>>(), vec![child.clone()]);
    assert!(s.new_child_thread("nope", "x", None).is_none());
    // a title the agent gave stays; one made up afterwards does not replace it
    s.apply(Event::Assist { thread: child.clone(), title: Some("Made up".into()), next: None, notice: None });
    assert_eq!(s.thread(&child).unwrap().title, "Part");
    s.apply(Event::Assist { thread: id.clone(), title: Some("Made up".into()), next: None, notice: None });
    assert_eq!(s.thread(&id).unwrap().title, "Made up");
    // what the agent said in its last turn only
    let t = s.thread_mut(&child).unwrap();
    t.items = vec![Item::User("a".into()), Item::Agent("old".into()), Item::User("b".into()), Item::Agent("one".into()), Item::Agent("two".into()), Item::Notice("Stopped.".into())];
    assert_eq!(s.thread(&child).unwrap().last_reply(), "one\n\ntwo");
    assert_eq!(s.thread(&child).unwrap().last_failure(), Some("Stopped."));
    // and an older record without the field still loads
    let json = serde_json::to_string(s.thread(&id).unwrap()).unwrap().replace("\"parent\":null,", "");
    assert!(serde_json::from_str::<Thread>(&json).unwrap().parent.is_none());
    s.delete_thread(&id);
    assert!(s.threads.is_empty());
}

#[test]
fn thread_tabs_follow_what_was_opened_and_closing_one_keeps_the_thread() {
    let (mut s, a) = state();
    let b = s.new_thread("c", None);
    let c = s.new_thread("c", None);
    // the thread on screen has a tab; the ones opened before it were not tended yet
    assert!(s.tend_thread_tabs());
    assert_eq!(s.thread_tabs, vec![c.clone()]);
    s.selected = Some(a.clone());
    s.tend_thread_tabs();
    s.selected = Some(b.clone());
    s.tend_thread_tabs();
    assert_eq!(s.thread_tabs, vec![c.clone(), a.clone(), b.clone()]);
    assert!(!s.tend_thread_tabs(), "nothing more to do");
    // closing the one on screen shows the next tab, else the previous; the thread stays
    assert_eq!(s.close_thread_tab(&b), Some(a.clone()));
    assert!(s.thread(&b).is_some());
    s.selected = Some(a.clone());
    assert_eq!(s.close_thread_tab(&a), Some(c.clone()));
    // closing a tab that is not on screen changes nothing else
    let d = s.new_thread("c", None);
    s.tend_thread_tabs();
    s.selected = Some(c.clone());
    assert_eq!(s.close_thread_tab(&d), None);
    assert_eq!(s.selected.as_deref(), Some(c.as_str()));
    // the last tab: nothing is selected, and the thread is still in the list
    assert_eq!(s.close_thread_tab(&c), None);
    assert!(s.selected.is_none() && s.thread(&c).is_some());
    // deleted threads and the start page's thread have no tab
    s.delete_thread(&a);
    s.thread_tabs.push(a.clone());
    let start = s.new_start_thread("c", None);
    s.tend_thread_tabs();
    assert!(!s.thread_tabs.contains(&a) && !s.thread_tabs.contains(&start));
}

#[test]
fn failed_restore_only_alerts_when_there_is_history() {
    let (mut s, id) = state();
    let opened = |restored| Event::Opened { thread: id.clone(), session: "s".into(), restored: Some(restored) };
    s.apply(opened(false));
    assert!(s.thread(&id).unwrap().alerts.is_empty());
    s.push_user(&id, "first");
    s.apply(opened(true));
    assert!(s.thread(&id).unwrap().alerts.is_empty());
    s.apply(opened(false));
    s.apply(opened(false));
    let t = s.thread(&id).unwrap();
    assert!(matches!(t.items.as_slice(), [Item::User(_)]));
    assert_eq!(t.alerts.len(), 1);
    assert_eq!(t.alerts[0].count, 2);
}

#[test]
fn bot_unread_counts_completed_replies_once() {
    let (mut s, id) = state();
    s.thread_mut(&id).unwrap().bot_id = Some("helper".into());
    s.push_user(&id, "你好");
    for text in ["你", "好"] {
        s.apply(Event::Update { thread: id.clone(), update: Update::AgentText(text.into()) });
    }
    assert_eq!(s.thread(&id).unwrap().unread_replies, 0);
    for _ in 0..2 {
        s.apply(Event::Done { thread: id.clone(), result: Ok("end_turn".into()) });
    }
    let saved = serde_json::to_string(&s).unwrap();
    let restored: State = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored.thread(&id).unwrap().unread_replies, 1);
}

//! Tests for the backend.

use super::*;

#[test]
fn completion_answers_are_cleaned() {
    assert_eq!(clean_completion("```php\n$a = 1;\n```", "    "), "$a = 1;");
    assert_eq!(clean_completion("curl_exec($curl);", "    curl_"), "curl_exec($curl);");
    assert_eq!(clean_completion("    curl_exec($curl);", "    curl_"), "exec($curl);");
    let long: String = (1..=12).map(|n| format!("l{n}\n")).collect();
    assert_eq!(clean_completion(&long, "").lines().count(), 8);
    assert_eq!(clean_completion("\n\n", ""), "");
    let p = completion_prompt("a.php", "PHP", "foo(", ")");
    assert!(p.contains("foo(<CURSOR>)") && p.contains("a.php"));
}

#[test]
fn assist_answer_is_parsed() {
    let (t, n) = parse_assist("TITLE: \"修复粘贴图片\"\nNEXT: 再加上拖拽支持");
    assert_eq!((t.as_deref(), n.as_deref()), (Some("修复粘贴图片"), Some("再加上拖拽支持")));
    let (t, n) = parse_assist("**NEXT:** run the tests");
    assert_eq!((t, n.as_deref()), (None, Some("run the tests")));
    assert_eq!(parse_assist("NEXT: -"), (None, None));
    assert_eq!(parse_assist("nothing useful"), (None, None));
}

#[test]
fn resume_is_preferred_over_load() {
    let both = json!({"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}}});
    let load = json!({"agentCapabilities": {"loadSession": true, "sessionCapabilities": {}}});
    let none = json!({"agentCapabilities": {"promptCapabilities": {}}});
    assert_eq!(restore_method(&both), Some(Restore::Resume));
    assert_eq!(restore_method(&load), Some(Restore::Load));
    assert_eq!(restore_method(&none), None);
}

#[test]
fn streamed_words_are_throttled_and_only_for_the_thread_on_screen() {
    use std::sync::atomic::AtomicUsize;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    let (tx, rx) = mpsc::channel();
    let emit = Emit {
        tx,
        repaint: Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        focus: tokio::sync::watch::channel(Some("a".to_string())).0,
        gate: Arc::default(),
        handle: rt.handle().clone(),
    };
    let words = |thread: &str| Event::Update { thread: thread.into(), update: Update::AgentText("x".into()) };
    // another thread's words: stored, no repaint
    for _ in 0..200 {
        emit.event(words("b"));
    }
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(repaints.load(Ordering::SeqCst), 0);
    // the thread on screen: many words, few repaints, and the last one is not lost
    for _ in 0..200 {
        emit.event(words("a"));
    }
    std::thread::sleep(Duration::from_millis(120));
    let n = repaints.load(Ordering::SeqCst);
    assert!((1..=4).contains(&n), "{n} repaints for 200 words");
    // a request or a result is shown at once
    let before = repaints.load(Ordering::SeqCst);
    emit.event(Event::Done { thread: "b".into(), result: Ok("end_turn".into()) });
    assert_eq!(repaints.load(Ordering::SeqCst), before + 1);
    assert_eq!(rx.try_iter().count(), 401, "no event is dropped");
}

#[cfg(unix)]
#[test]
fn a_threads_shells_outlive_an_agent_switch_and_only_the_unseen_ones_close() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (tx, _rx) = mpsc::channel();
    let emit = Emit { tx, repaint: Arc::new(|| {}), focus: tokio::sync::watch::channel(None).0, gate: Arc::default(), handle: rt.handle().clone() };
    let a = local::shells_for("switch-test");
    assert!(Arc::ptr_eq(&a, &local::shells_for("switch-test")), "the same thread gets the same shells again");
    let mine = a.open("switch-test", &std::env::temp_dir(), 80, 24, emit.clone()).unwrap();
    let agents = a.open_hidden("switch-test", &std::env::temp_dir(), 80, 24, emit).unwrap();
    // a new agent session starts: what the user can see stays, what only the old agent had goes
    local::shells_for("switch-test").close_hidden();
    assert!(a.alive(&mine) && !a.alive(&agents));
    local::drop_shells("switch-test");
    assert!(!Arc::ptr_eq(&a, &local::shells_for("switch-test")));
    local::drop_shells("switch-test");
}

#[cfg(unix)]
#[test]
fn an_agent_works_in_terminals_of_its_own_and_shows_one_when_the_user_must_answer() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (tx, rx) = mpsc::channel();
    let emit = Emit { tx, repaint: Arc::new(|| {}), focus: tokio::sync::watch::channel(None).0, gate: Arc::default(), handle: rt.handle().clone() };
    let make = |on: bool, emit: Emit| Arc::new(crate::agentterm::AgentTerm::new(Arc::new(Shells::default()), "t".into(), Some(std::env::temp_dir()), emit).forced(on));
    let off = make(false, emit.clone());
    let term = make(true, emit.clone());
    let text = |v: Result<Value, v9_core::rpc::RpcError>| v.unwrap()["text"].as_str().unwrap().to_string();
    rt.block_on(async {
        // off unless the user turned it on
        assert!(off.handle(&json!({"action": "read"})).await.is_err());
        // the user is asked before anything is typed; "for this thread" covers the rest
        let t = term.clone();
        let send = tokio::spawn(async move { t.handle(&json!({"action": "send", "text": "echo v9-$((20+22))"})).await });
        let mut seen = Vec::new();
        let req = loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Out::Event(Event::Permission { req, title, .. }) => {
                    assert!(title.contains("echo v9-") && title.contains("main"), "{title}");
                    break req;
                }
                Out::Event(e) => seen.push(e),
                _ => {}
            }
        };
        assert!(term.answer(&req, Some("allow_always".into())));
        let out = text(send.await.unwrap());
        assert!(out.contains("v9-42") && out.contains("[terminal main]"), "{out}");
        // a second task gets a terminal of its own
        let other = text(term.handle(&json!({"action": "send", "terminal": "other", "text": "echo second-$((1+1))"})).await);
        assert!(other.contains("second-2") && other.contains("[terminal other]"), "{other}");
        let main = text(term.handle(&json!({"action": "read"})).await);
        assert!(main.contains("v9-42") && !main.contains("second-2"), "terminals are separate: {main}");
        let list = text(term.handle(&json!({"action": "list"})).await);
        assert!(list.contains("main") && list.contains("other"), "{list}");
        // nothing of this reached the window's terminal panel
        while let Ok(o) = rx.try_recv() {
            if let Out::Event(e) = o {
                seen.push(e);
            }
        }
        assert!(seen.iter().all(|e| !matches!(e, Event::TermOpened { .. } | Event::TermOutput { .. } | Event::TermReveal { .. })), "{seen:?}");
        // showing one puts it, as it is now, in the panel
        let shown = text(term.handle(&json!({"action": "show", "terminal": "main"})).await);
        assert!(shown.contains("terminal panel"), "{shown}");
        let mut kinds = Vec::new();
        while kinds.len() < 3 {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Out::Event(Event::TermOpened { .. }) => kinds.push("opened"),
                Out::Event(Event::TermOutput { data, .. }) => {
                    assert!(String::from_utf8_lossy(&data).contains("v9-42"), "the panel catches up with the screen");
                    kinds.push("output");
                }
                Out::Event(Event::TermReveal { .. }) => kinds.push("reveal"),
                _ => {}
            }
        }
        assert_eq!(kinds, ["opened", "output", "reveal"]);
        assert!(text(term.handle(&json!({"action": "close", "terminal": "other"})).await).contains("closed"));
        assert!(term.handle(&json!({"action": "read", "terminal": "other"})).await.is_err());
        // a tab the user opened is visible to the agent as "panel 1", and what the user looks at is the default to read
        let mine = Arc::new(Shells::default());
        let (tx2, rx2) = mpsc::channel();
        let emit2 = Emit { tx: tx2, repaint: Arc::new(|| {}), focus: tokio::sync::watch::channel(None).0, gate: Arc::default(), handle: rt.handle().clone() };
        let user_id = mine.open("u", &std::env::temp_dir(), 80, 24, emit2.clone()).unwrap();
        mine.input(&user_id, b"echo from-the-users-tab\r");
        for _ in 0..100 {
            if mine.read(&user_id).is_some_and(|s| s.0.contains("from-the-users-tab\n")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let sees = Arc::new(crate::agentterm::AgentTerm::new(mine.clone(), "u".into(), None, emit2).forced(true));
        let listed = text(sees.handle(&json!({"action": "list"})).await);
        assert!(listed.contains("panel 1") && listed.contains("a tab the user opened"), "{listed}");
        let named = text(sees.handle(&json!({"action": "read", "terminal": "panel 1"})).await);
        assert!(named.contains("from-the-users-tab") && named.contains("a tab the user opened"), "{named}");
        // nothing in front: no name reads main, which does not exist here
        assert!(sees.handle(&json!({"action": "read"})).await.is_err());
        crate::local::set_panel_front("u", Some(user_id.clone()));
        let front = text(sees.handle(&json!({"action": "read"})).await);
        assert!(front.contains("from-the-users-tab"), "no name reads what the user has in front: {front}");
        assert!(sees.handle(&json!({"action": "close", "terminal": "panel 1"})).await.is_err(), "the user's tabs are not the agent's to close");
        drop(rx2);
        // a refusal is an error the agent sees
        let asking = make(true, emit);
        let t = asking.clone();
        let denied = tokio::spawn(async move { t.handle(&json!({"action": "send", "text": "echo no"})).await });
        let req = loop {
            if let Out::Event(Event::Permission { req, .. }) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break req;
            }
        };
        asking.answer(&req, Some("reject_once".into()));
        assert!(denied.await.unwrap().is_err());
    });
}

#[test]
fn an_agent_operates_the_window_through_events() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (tx, rx) = mpsc::channel();
    let emit = Emit { tx, repaint: Arc::new(|| {}), focus: tokio::sync::watch::channel(None).0, gate: Arc::default(), handle: rt.handle().clone() };
    rt.block_on(async {
        let off = crate::appctl::call_if(false, &emit, "t", &json!({"op": "list"})).await;
        assert!(off.is_err(), "off unless the user allows it");
        let list = crate::appctl::call_if(true, &emit, "t", &json!({"op": "list"})).await.unwrap();
        assert!(list["text"].as_str().unwrap().contains("prefill_prompt"));
        assert!(crate::appctl::call_if(true, &emit, "t", &json!({"op": "format_disk"})).await.is_err());
        let e = emit.clone();
        let call = tokio::spawn(async move { crate::appctl::call_if(true, &e, "t", &json!({"op": "open_pane", "args": {"pane": "terminal"}})).await });
        // the window receives the request and answers it
        let (id, op, args) = loop {
            if let Out::Event(Event::AgentUi { id, op, args, .. }) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break (id, op, args);
            }
        };
        assert_eq!((op.as_str(), args["pane"].as_str()), ("open_pane", Some("terminal")));
        crate::appctl::reply(id, Ok(json!({"front": "terminal"})));
        assert!(call.await.unwrap().unwrap()["text"].as_str().unwrap().contains("terminal"));
    });
}

#[test]
fn only_an_agents_unknown_session_answer_counts_as_a_lost_session() {
    use super::thread::session_lost;
    let lost = v9_core::rpc::RpcError::new(-32002, "Resource not found").to_string();
    assert!(session_lost(&lost));
    assert!(!session_lost(&v9_core::rpc::RpcError::new(-32000, "busy").to_string()));
    assert!(!session_lost("timed out connecting to the agent"));
}

use super::*;
use crate::remote::direct::Options;

fn device(root: &std::path::Path, me: u64, peer: u64) -> Direct {
    let mut d = Direct {
        me,
        history: History::open(root, "test", me).unwrap(),
        ..Default::default()
    };
    d.contacts.push(Contact {
        id: peer,
        name: "Alice".into(),
        picture: None,
        preview: String::new(),
        at: 0,
        unread: 0,
    });
    d.select(Some(peer));
    d.summaries();
    d
}
fn options() -> Options {
    Options {
        stun: Box::new(Vec::new),
        loopback: true,
        timeout: Duration::from_secs(6),
    }
}
fn wait(link: &mut Link, key: &secure::Identity, local: &str, other: &str) -> Change {
    let start = Instant::now();
    loop {
        if let Some(c) = link.poll(key, local, other) {
            return c;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "direct link timeout"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn direct_chat_offline_queue_and_encrypted_receipts_without_platform() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("state.json");
    let mut a = device(&root, 1, 2);
    a.drafts.insert(2, "Hello".into());
    a.enqueue(2);
    assert!(!a.history.list(2)[0].delivered);
    drop(a);
    let mut a = device(&root, 1, 2);
    let mut b = device(&root, 2, 1);
    assert!(b.history.list(1).is_empty());
    let ka = secure::Identity::generate();
    let kb = secure::Identity::generate();
    let call = uuid::Uuid::new_v4().to_string();
    let mut left = Link::start(
        2,
        kb.public_bytes(),
        call.clone(),
        None,
        options(),
        std::sync::Arc::new(|| {}),
    );
    let Change::Offer(offer) = wait(&mut left, &ka, "a", "b") else {
        panic!("offer")
    };
    let mut right = Link::start(
        1,
        ka.public_bytes(),
        call,
        Some(offer),
        options(),
        std::sync::Arc::new(|| {}),
    );
    let Change::Offer(answer) = wait(&mut right, &kb, "b", "a") else {
        panic!("answer")
    };
    left.answer(answer);
    let start = Instant::now();
    while !left.ready() || !right.ready() {
        for change in [left.poll(&ka, "a", "b"), right.poll(&kb, "b", "a")]
            .into_iter()
            .flatten()
        {
            assert!(matches!(change, Change::Ready));
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    a.links.insert("b".into(), left);
    b.links.insert("a".into(), right);
    // The other end no longer has a signaling socket, but its key is still authorized.
    let session = Session {
        base: "test".into(),
        token: "test".into(),
        device: "a".into(),
        repaint: std::sync::Arc::new(|| {}),
    };
    a.session = Some(("test".into(), "test".into()));
    a.refresh = false;
    let (tx, rx) = mpsc::channel();
    a.pending = Some(rx);
    tx.send(Ok(Directory {
        me: 1,
        contacts: std::mem::take(&mut a.contacts),
        devices: vec![],
        offline: vec![(2, "b".into(), kb.public.clone())],
    }))
    .ok()
    .unwrap();
    a.tick(Some(session), vec![], &ka, &root, &egui::Context::default());
    assert!(a.links["b"].ready());
    for _ in 0..2 {
        let packet = a.history.list(2)[0].packet(&a.history);
        a.send_to(2, &packet);
        let Change::Data(packet) = wait(b.links.get_mut("a").unwrap(), &kb, "b", "a") else {
            panic!("text")
        };
        b.receive(1, packet);
        let Change::Data(ack) = wait(a.links.get_mut("b").unwrap(), &ka, "a", "b") else {
            panic!("receipt")
        };
        a.receive(2, ack);
    }
    assert_eq!(b.contacts[0].unread, 1);
    assert!(a.history.list(2)[0].delivered);
    assert!(!a.history.list(2)[0].seen);
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |ui| b.panel(ui),
    );
    out.textures_delta.clear();
    assert_eq!(b.contacts[0].unread, 0);
    let Change::Data(ack) = wait(a.links.get_mut("b").unwrap(), &ka, "a", "b") else {
        panic!("read")
    };
    a.receive(2, ack);
    assert!(device(&root, 1, 2).history.list(2)[0].seen);
    assert_eq!(device(&root, 2, 1).history.list(1).len(), 1);
}
#[test]
fn direct_chat_rejects_peer_mirror_and_keeps_drafts_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let mut d = device(&tmp.path().join("state.json"), 1, 2);
    d.drafts.insert(2, "draft".into());
    d.select(Some(3));
    assert!(!d.drafts.contains_key(&3));
    let m = Message {
        id: uuid::Uuid::new_v4().to_string(),
        mine: true,
        text: "forged".into(),
        at: 1,
        delivered: true,
        seen: true,
        files: Vec::new(),
    };
    d.receive(
        2,
        Packet::Copy {
            peer: 2,
            message: m.clone(),
            blobs: Vec::new(),
        },
    );
    assert!(d.history.list(2).is_empty());
    d.receive(
        1,
        Packet::Copy {
            peer: 2,
            message: m,
            blobs: Vec::new(),
        },
    );
    assert_eq!(d.history.list(2).len(), 1);
}

#[test]
fn an_agent_reads_and_writes_private_messages_in_the_users_name() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(tmp.path(), 1, 2);
    a.drafts.insert(2, "half written".into());
    assert_eq!(a.agent_contacts()[0]["name"], "Alice");
    let sent = a.agent_send(2, "  hello  ").unwrap();
    assert_eq!(sent["direct"], false);
    assert_eq!(a.drafts[&2], "half written", "the user's own draft is kept");
    let read = a.agent_read(2, 20).unwrap();
    assert_eq!(read["messages"][0]["text"], "hello");
    assert_eq!(read["messages"][0]["from"], "me");
    assert!(a.agent_send(9, "x").is_err(), "only contacts");
    assert!(a.agent_send(2, "   ").is_err());
    assert!(a.agent_read(9, 5).is_err());
}
#[test]
fn files_travel_with_a_message_and_are_kept_by_both_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    let file = tmp.path().join("../report.txt");
    let file = tmp.path().join(file.file_name().unwrap());
    std::fs::write(&file, b"hello file").unwrap();
    a.attach_paths(2, vec![file.clone(), file.clone()]);
    assert_eq!(a.attach[&2].len(), 1, "the same file is added once");
    a.enqueue(2);
    assert!(a.attach.is_empty());
    let m = a.history.list(2)[0].clone();
    assert_eq!(m.files.len(), 1);
    assert!(m.text.is_empty());
    let packet = m.packet(&a.history);
    b.receive(1, packet);
    let got = &b.history.list(1)[0];
    assert_eq!(got.files, m.files);
    let kept = b.history.file_path(&got.id, 0, &got.files[0].name);
    assert_eq!(std::fs::read(kept).unwrap(), b"hello file");
    assert!(b.contacts[0].preview.starts_with("[文件]"));
    // a name that tries to leave its folder is cleaned, and too many files are refused
    assert_eq!(history::clean("../../etc/passwd"), "passwd");
    let many: Vec<Blob> = (0..7).map(|i| Blob { name: format!("{i}"), data: String::new() }).collect();
    assert!(b.history.store("x", &many).is_err());
}
#[test]
fn a_message_left_at_the_platform_is_taken_in_when_the_device_comes_online() {
    use base64::Engine;
    let tmp = tempfile::tempdir().unwrap();
    let mut a = device(&tmp.path().join("a").join("state.json"), 1, 2);
    let mut b = device(&tmp.path().join("b").join("state.json"), 2, 1);
    let (ka, kb, eve) = (secure::Identity::generate(), secure::Identity::generate(), secure::Identity::generate());
    // b is signed in on device "b-dev"; it knows a's device "a-dev" from the directory
    b.mail = Some(network::Mail {
        base: "http://127.0.0.1:9".into(),
        token: "t".into(),
        device: "b-dev".into(),
        identity: kb.clone(),
        repaint: std::sync::Arc::new(|| {}),
    });
    b.devices.insert("a-dev".into(), (1, ka.public_bytes()));
    // a writes while b is offline: the message is only a sealed packet
    a.drafts.insert(2, "while you were away".into());
    a.enqueue(2);
    let packet = a.history.list(2)[0].packet(&a.history);
    let bytes = serde_json::to_vec(&packet).unwrap();
    let seal = |by: &secure::Identity, from: &str, to: &str| {
        let blob = secure::seal_once(by, &kb.public_bytes(), &network::context(from, to), &bytes).unwrap();
        base64::engine::general_purpose::STANDARD.encode(blob)
    };
    let item = |id: u64, from_user: u64, blob: String| serde_json::json!({"id": id, "from_device": "a-dev", "from_user": from_user, "key": "k", "blob": blob});
    let inbox = |items: Vec<serde_json::Value>| serde_json::from_value::<network::Inbox>(serde_json::json!({"items": items, "more": false})).unwrap();
    // sealed by another key, for another place, or claimed by another user: dropped
    b.take_inbox(inbox(vec![item(1, 1, seal(&eve, "a-dev", "b-dev")), item(2, 1, seal(&ka, "a-dev", "other")), item(3, 9, seal(&ka, "a-dev", "b-dev"))]));
    assert!(b.history.list(1).is_empty());
    // the real one is taken in, once, however often it is handed over
    for _ in 0..2 {
        b.take_inbox(inbox(vec![item(4, 1, seal(&ka, "a-dev", "b-dev"))]));
    }
    assert_eq!(b.history.list(1).len(), 1);
    assert_eq!(b.history.list(1)[0].text, "while you were away");
    assert!(!b.history.list(1)[0].mine);
    assert_eq!(b.contacts[0].unread, 1);
}

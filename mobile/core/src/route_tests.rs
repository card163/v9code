use super::*;
use channel::{Bound, Channel, Event, Upgrade};
use std::net::TcpListener;
include!("../../../crates/v9-client/src/remote/test_relay.rs");

fn exercise(direct: bool) {
    let relay = relay();
    let (a, b) = (secure::Identity::generate(), secure::Identity::generate());
    let upgrade = Upgrade {
        options: Arc::new(|| direct::Options {
            stun: Box::new(Vec::new),
            loopback: true,
            timeout: Duration::from_secs(5),
        }),
        repaint: Arc::new(|| {}),
    };
    let channel = Channel::controller(end(&relay, "a"), a.clone(), b.public_bytes(), bound())
        .unwrap()
        .with_direct(upgrade.clone());
    let mut host = Channel::controlled(end(&relay, "b"), b, a.public_bytes(), bound());
    if direct {
        host = host.with_direct(upgrade);
    }
    let mut app = App::default();
    app.view["host"] = json!("dev-b");
    app.link = Some(Link {
        channel,
        connected: false,
        lost: false,
        attempt: 0,
        start: Instant::now(),
        loading: None,
    });
    let until = Instant::now() + Duration::from_secs(12);
    let mut sent = false;
    use base64::{engine::general_purpose::STANDARD, Engine};
    let png="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let voice = STANDARD.encode([b"0000ftypM4A ".as_slice(), &vec![0; 150_000]].concat());
    let mut got_photo = false;
    loop {
        assert!(Instant::now() < until, "route timeout: {:?}", app.view);
        app.act(json!({"op":"tick"})).unwrap();
        if app.view["approval"]["req"] == "q" && app.view["approval"]["waiting"] != true {
            let mut reply = json!({"op":"answer","req":"q","title":"Run?","thread":"wrong","host":"dev-b","option":"y"});
            assert!(app.act(reply.clone()).is_err());
            reply["thread"] = json!("t");
            if !direct {
                reply["decline"] = json!("yes")
            }
            app.act(reply.clone()).unwrap();
            assert!(app.act(reply).is_err());
        }
        for event in host.poll() {
            match event {
                Event::Message(m) => {
                    let v: V = serde_json::from_str(&m).unwrap();
                    match s(&v["t"]) {
                        "hello" => {
                            assert!(host
                                .send(r#"{"t":"welcome","version":7,"threads":[{"id":"t","busy":true}],"projects":[]}"#))
                        }
                        "watch" => {
                            assert_eq!(host.is_direct(), direct);
                            assert_eq!(
                                app.view["status"],
                                if direct {
                                    "局域网直连"
                                } else {
                                    "平台中继"
                                }
                            );
                            let mut cancel =
                                json!({"op":"cancel","thread":"t","host":"dev-b","start":"wrong"});
                            assert!(app.act(cancel.clone()).is_err());
                            app.act(json!({"op":"tick"})).unwrap();
                            cancel["start"] =
                                json!(app.view["run"]["start"].as_u64().unwrap().to_string());
                            app.act(cancel).unwrap();
                        }
                        "cancel" => {
                            assert_eq!(v["thread"], "t");
                            for (kind, data) in [("photo", png), ("voice", voice.as_str())] {
                                app.act(json!({"op":"media","thread":"t","text":"说明","kind":kind,"data":data,"token":kind})).unwrap();
                                assert_eq!(app.view["mediaSent"], kind);
                            }
                        }
                        "attached" => {
                            assert_eq!(v["thread"], "t");
                            assert_eq!(v["text"], "说明");
                            let item = &v["items"][0];
                            if item["name"].is_null() {
                                assert_eq!(item["data"], png);
                                got_photo = true;
                                continue;
                            }
                            assert!(got_photo && s(&item["name"]).ends_with(".m4a"));
                            assert_eq!(item["data"], voice);
                            assert!(host.send(r#"{"t":"items","thread":"t","from":0,"items":[{"Permission":{"req":"q","title":"Run?","options":[{"id":"y","name":"Allow"}],"answer":null}}]}"#));
                        }
                        "answer" => {
                            assert_eq!(v["req"], "q");
                            assert_eq!(v["thread"], "t");
                            assert_eq!(v["option"], if direct { json!("y") } else { V::Null });
                            assert!(host.send(r#"{"t":"items","thread":"t","from":0,"items":[{"Permission":{"req":"q","title":"Run?","options":[],"answer":"Resolved"}}]}"#));
                            while !app.view["approval"].is_null() {
                                assert!(Instant::now() < until);
                                app.act(json!({"op":"tick"})).unwrap();
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            assert_eq!(app.view["items"][0]["permission"]["answer"], "Resolved");
                            host.close();
                            while app.retry.is_none() {
                                assert!(Instant::now() < until);
                                app.act(json!({"op":"tick"})).unwrap();
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            assert_eq!(app.retry.as_ref().unwrap().0, "dev-b");
                            app.reset_link();
                            assert!(app.retry.is_none());
                            return;
                        }
                        _ => panic!("{m}"),
                    }
                }
                Event::Closed(e) => panic!("{e}"),
                _ => {}
            }
        }
        if !sent
            && app.view["connected"] == true
            && app.link.as_ref().unwrap().channel.is_direct() == direct
            && host.is_direct() == direct
        {
            app.act(json!({"op":"watch","id":"t"})).unwrap();
            sent = true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn mobile_upgrades_and_recovers() {
    exercise(true)
}
#[test]
fn mobile_keeps_relay_with_legacy_peer() {
    exercise(false)
}

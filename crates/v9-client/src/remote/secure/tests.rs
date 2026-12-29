use super::*;

fn binding() -> Binding<'static> {
    Binding { tunnel: "t-1", controller: "dev-a", controlled: "dev-b" }
}

/// A finished handshake between a controller and a controlled device.
fn pair() -> (Session, Session, Identity, Identity) {
    let (a, b) = (Identity::generate(), Identity::generate());
    let (opening, first) = open(&a, &b.public_bytes(), &binding()).unwrap();
    let (controlled, answer) = accept(&b, &binding(), &first, &a.public_bytes()).unwrap();
    let controller = opening.finish(&answer).unwrap();
    (controller, controlled, a, b)
}

#[test]
fn identities_are_made_valid_and_different() {
    let (a, b) = (Identity::generate(), Identity::generate());
    assert!(a.is_valid() && b.is_valid());
    assert_ne!(a.public, b.public);
    assert_eq!(a.public.len(), 43, "the form the platform's directory takes");
    assert_eq!(parse_public(&a.public), Some(a.public_bytes()));
    assert!(!format!("{a:?}").contains(&a.private), "the private key never shows in a log");
    // damaged files are not used
    assert!(!Identity { private: "x".into(), public: a.public.clone() }.is_valid());
    assert!(!Identity { private: a.private.clone(), public: "A".repeat(43) }.is_valid());
    assert_eq!(parse_public(&"A".repeat(43)), None, "the all-zero point is no key");
    assert_eq!(parse_public("short"), None);
}

#[test]
fn both_ends_talk_in_both_directions() {
    let (mut controller, mut controlled, a, b) = pair();
    assert_eq!(controller.peer(), b.public_bytes());
    assert_eq!(controlled.peer(), a.public_bytes(), "each end knows who proved what");

    for message in [&b"hello"[..], b"", b"{\"type\":\"watch\",\"thread\":\"t1\"}"] {
        let frames = controller.seal(message).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(controlled.open(&frames[0]).unwrap().as_deref(), Some(message));
    }
    let back = controlled.seal(b"and back").unwrap();
    assert_eq!(controller.open(&back[0]).unwrap().as_deref(), Some(&b"and back"[..]));
}

#[test]
fn the_wire_carries_no_plaintext() {
    let (mut controller, _, _, _) = pair();
    let secret = b"the agent will run rm -rf on the project";
    let frames = controller.seal(secret).unwrap();
    for frame in &frames {
        assert!(!frame.windows(8).any(|w| secret.windows(8).any(|s| s == w)), "no run of the plaintext shows");
    }
    // the same message twice is not the same ciphertext
    let again = controller.seal(secret).unwrap();
    assert_ne!(frames, again);
}

#[test]
fn big_messages_are_cut_and_put_together() {
    let (mut controller, mut controlled, _, _) = pair();
    let big: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    let frames = controller.seal(&big).unwrap();
    assert!(frames.len() > 40, "cut into many frames: {}", frames.len());
    assert!(frames.iter().all(|f| f.len() <= 65_535), "every frame is a legal Noise message");
    let mut got = None;
    for (i, frame) in frames.iter().enumerate() {
        let out = controlled.open(frame).unwrap();
        if i + 1 < frames.len() {
            assert!(out.is_none(), "nothing is delivered before the last piece");
        } else {
            got = out;
        }
    }
    assert_eq!(got.unwrap(), big);
    // and the session goes on
    let next = controller.seal(b"after").unwrap();
    assert_eq!(controlled.open(&next[0]).unwrap().as_deref(), Some(&b"after"[..]));
}

#[test]
fn a_message_over_the_limit_is_refused() {
    let (mut controller, _, _, _) = pair();
    assert!(controller.seal(&vec![0u8; MAX_MESSAGE + 1]).is_err());
}

#[test]
fn tampering_replay_and_reordering_are_caught() {
    let (mut controller, mut controlled, _, _) = pair();
    let one = controller.seal(b"one").unwrap().remove(0);
    let two = controller.seal(b"two").unwrap().remove(0);

    // a flipped bit
    let mut bent = one.clone();
    let last = bent.len() - 1;
    bent[last] ^= 1;
    assert!(controlled.open(&bent).is_err());

    // the platform cannot reorder: the second frame first fails
    assert!(controlled.open(&two).is_err());

    // an honest receiver that is still in step takes them in order, and a replay of one fails
    let (mut controller, mut controlled, _, _) = pair();
    let one = controller.seal(b"one").unwrap().remove(0);
    assert_eq!(controlled.open(&one).unwrap().as_deref(), Some(&b"one"[..]));
    assert!(controlled.open(&one).is_err(), "a replayed frame is not accepted");
}

#[test]
fn a_caller_with_the_wrong_key_is_refused_before_an_answer_is_made() {
    let (a, b, stranger) = (Identity::generate(), Identity::generate(), Identity::generate());
    let (_, first) = open(&a, &b.public_bytes(), &binding()).unwrap();
    // the platform said the caller is the stranger: the controlled device does not answer
    assert!(accept(&b, &binding(), &first, &stranger.public_bytes()).is_err());
    assert!(accept(&b, &binding(), &first, &a.public_bytes()).is_ok());
}

#[test]
fn the_wrong_controlled_device_cannot_answer() {
    let (a, b, impostor) = (Identity::generate(), Identity::generate(), Identity::generate());
    // the controller asks for b; an impostor (the platform, say) holds another key and answers
    let (opening, first) = open(&a, &b.public_bytes(), &binding()).unwrap();
    assert!(accept(&impostor, &binding(), &first, &a.public_bytes()).is_err(), "it cannot even read the first message");
    let (_, answer) = {
        let (opening2, first2) = open(&a, &impostor.public_bytes(), &binding()).unwrap();
        let r = accept(&impostor, &binding(), &first2, &a.public_bytes()).unwrap();
        drop(opening2);
        r
    };
    assert!(opening.finish(&answer).is_err(), "an answer made for another handshake is rejected");
}

#[test]
fn a_handshake_works_for_its_own_tunnel_and_devices_only() {
    let (a, b) = (Identity::generate(), Identity::generate());
    let (_, first) = open(&a, &b.public_bytes(), &binding()).unwrap();
    for other in [
        Binding { tunnel: "t-2", controller: "dev-a", controlled: "dev-b" },
        Binding { tunnel: "t-1", controller: "dev-x", controlled: "dev-b" },
        Binding { tunnel: "t-1", controller: "dev-a", controlled: "dev-y" },
    ] {
        assert!(accept(&b, &other, &first, &a.public_bytes()).is_err(), "replayed into another context");
    }
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    let (_, mut controlled, _, b) = pair();
    assert!(controlled.open(&[]).is_err());
    assert!(controlled.open(&[1, 2, 3]).is_err());
    assert!(accept(&b, &binding(), &[0; 10], &[1; 32]).is_err());
    // a key the library dislikes is an error or an unusable handshake, never a panic
    let a = Identity::generate();
    let _ = open(&a, &[0; 32], &binding());
}

#[test]
fn the_safety_code_is_the_same_on_both_screens_and_changes_with_either_key() {
    let (a, b, c) = (Identity::generate(), Identity::generate(), Identity::generate());
    let on_a = safety_code(&a.public_bytes(), &b.public_bytes());
    let on_b = safety_code(&b.public_bytes(), &a.public_bytes());
    assert_eq!(on_a, on_b, "the order the two keys come in does not matter");
    assert_eq!(on_a.split(' ').count(), 8);
    assert!(on_a.split(' ').all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())));
    assert_ne!(on_a, safety_code(&a.public_bytes(), &c.public_bytes()), "another key for b: another code");
    assert_ne!(on_a, safety_code(&c.public_bytes(), &b.public_bytes()), "another key for a: another code");
    assert_eq!(on_a, safety_code(&a.public_bytes(), &b.public_bytes()), "stable");
}

#[test]
fn a_message_for_an_offline_device_opens_only_there_and_only_from_its_sender() {
    let (alice, bob, eve) = (Identity::generate(), Identity::generate(), Identity::generate());
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    for message in [&b"hello"[..], &big[..], &b""[..]] {
        let blob = seal_once(&alice, &bob.public_bytes(), "a>b", message).unwrap();
        assert_eq!(open_once(&bob, &alice.public_bytes(), "a>b", &blob).unwrap(), message);
        // not by another receiver, another claimed sender, or in another place
        assert!(open_once(&eve, &alice.public_bytes(), "a>b", &blob).is_err());
        assert!(open_once(&bob, &eve.public_bytes(), "a>b", &blob).is_err());
        assert!(open_once(&bob, &alice.public_bytes(), "a>c", &blob).is_err());
        // not altered or cut short
        let mut altered = blob.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        assert!(open_once(&bob, &alice.public_bytes(), "a>b", &altered).is_err());
        assert!(open_once(&bob, &alice.public_bytes(), "a>b", &blob[..blob.len() - 5]).is_err());
    }
    assert!(open_once(&bob, &alice.public_bytes(), "a>b", &[]).is_err());
}

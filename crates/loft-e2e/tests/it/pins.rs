//! Pinned messages: the same for both people and on all their devices.

use loft_client::{Command, Content, ConversationId, MessageId};
use loft_data::{Body, SignedEntry};

use crate::adding::{join, pair_with_words};
use crate::world::World;
use crate::{friends, text};

fn pin(w: &mut World, i: usize, conversation: ConversationId, message: MessageId, on: bool) {
    w.tell(i, Command::Pin { conversation, message, on });
}

/// The texts of what is pinned.
fn pinned(w: &mut World, i: usize, conversation: ConversationId) -> Vec<String> {
    let seen = w.see(i);
    let chat = seen.conversation(conversation).expect("the conversation");
    let of = |id: &MessageId| chat.messages.iter().find(|m| m.id == *id).expect("a message");
    chat.pinned.iter().map(|id| format!("{:?}", of(id).content)).collect()
}

#[test]
fn either_person_pins_for_both_and_on_all_devices() {
    for attic in [false, true] {
        let (mut w, _) = pair_with_words(attic);
        w.say(0, "the address");
        w.say(1, "the code");
        let chat = w.talk(0);
        let (id, address, code) = (chat.id, chat.messages[0].id, chat.messages[1].id);
        pin(&mut w, 1, id, address, true);
        pin(&mut w, 0, id, code, true);
        let both = [text("the code"), text("the address")];
        // A new device learns them too.
        let desk = w.add_client();
        join(&mut w, 0, desk, false);
        for i in [0, 1, desk] {
            assert_eq!(pinned(&mut w, i, id), both, "client {i}");
            assert_eq!(w.talk(i).messages.len(), 2, "a pin is no message");
        }
        assert_eq!(w.talk(0).unread, 1, "only what Sam wrote");

        pin(&mut w, desk, id, address, false);
        for i in [0, 1, desk] {
            w.off(i);
            w.on(i);
            assert_eq!(pinned(&mut w, i, id), [text("the code")], "client {i} after a restart");
        }

        // Sam deletes it, so nothing of it is left.
        w.tell(1, Command::Delete { conversation: id, message: code });
        for i in [0, 1, desk] {
            assert!(pinned(&mut w, i, id).is_empty());
        }
        pin(&mut w, 0, id, code, true);
        assert!(pinned(&mut w, 0, id).is_empty());
        assert_eq!(w.see(0).problem, None);
    }
}

#[test]
fn pins_that_cross_end_equal() {
    for first in [false, true] {
        let mut w = friends();
        w.say(0, "one");
        w.say(0, "two");
        let chat = w.talk(0);
        let (id, one, two) = (chat.id, chat.messages[0].id, chat.messages[1].id);
        pin(&mut w, 0, id, one, true);
        w.attic_off();
        // Neither knows what the other one does.
        pin(&mut w, 0, id, one, first);
        pin(&mut w, 0, id, two, true);
        pin(&mut w, 1, id, one, !first);
        pin(&mut w, 1, id, two, true);
        pin(&mut w, 1, id, two, false);
        w.attic_on();
        w.run(3);
        assert_eq!(pinned(&mut w, 0, id), pinned(&mut w, 1, id));
        for i in [0, 1] {
            let before = pinned(&mut w, i, id);
            w.off(i);
            w.on(i);
            assert_eq!(pinned(&mut w, i, id), before);
        }
    }
}

#[test]
fn notes_have_pins_too_and_the_friend_sees_none() {
    let (mut w, _) = pair_with_words(false);
    let desk = w.add_client();
    join(&mut w, 0, desk, false);
    let id = w.see(0).notes.expect("notes").id;
    w.tell(0, Command::Send { conversation: id, text: "wifi".into() });
    let note = w.see(desk).notes.expect("notes").messages[0].id;
    pin(&mut w, desk, id, note, true);
    for i in [0, desk] {
        assert_eq!(pinned(&mut w, i, id), [text("wifi")]);
        w.off(i);
        w.on(i);
        assert_eq!(pinned(&mut w, i, id), [text("wifi")]);
    }
    assert!(w.see(1).notes.expect("notes").pinned.is_empty());
}

/// Versions before the pins skip bodies of a kind that they do not know. The attic tells nobody
/// about them either.
#[test]
fn a_pin_travels_in_a_body_of_its_own_kind_and_pushes_nothing() {
    let mut w = friends();
    let push = Command::EnablePush {
        endpoint: "https://push.example".into(),
        p256dh: vec![],
        auth: vec![],
        vapid_private: vec![],
    };
    w.tell(1, push);
    w.off(1);
    w.say(0, "hello");
    w.run(1);
    assert_eq!(w.pushes.len(), 1);
    let chat = w.talk(0);
    pin(&mut w, 0, chat.id, chat.messages[0].id, true);
    w.run(8);
    assert_eq!(w.pushes.len(), 1);
    let kinds = |disk: &std::collections::BTreeMap<Vec<u8>, Vec<u8>>| {
        let entries = disk.iter().filter(|(key, _)| key.starts_with(b"e/"));
        let entries = entries.filter_map(|(_, v)| postcard::from_bytes::<SignedEntry>(v).ok());
        entries.filter(|e| e.clone().open().unwrap().header().body.kind == Body::QUIET).count()
    };
    assert_eq!(kinds(&w.clients[0].disk), 1);
    w.on(1);
    w.run(2);
    assert_eq!(kinds(&w.clients[1].disk), 1);
    assert_eq!(pinned(&mut w, 1, chat.id), [format!("{:?}", Content::Text("hello".into()))]);
}

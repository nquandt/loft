//! What a person writes to themselves, on all their devices and nowhere else.

use std::sync::Arc;

use loft_client::{Attic, Command, Content, Conversation, Delivery, FileOut, FileState};
use loft_net::Route;

use crate::adding::{join, pair_with_words};
use crate::text;
use crate::world::World;

fn notes(w: &mut World, i: usize) -> Arc<Conversation> {
    w.see(i).notes.expect("everyone has notes")
}

fn note(w: &mut World, i: usize, text: &str) {
    let conversation = notes(w, i).id;
    w.tell(i, Command::Send { conversation, text: text.into() });
}

fn texts(w: &mut World, i: usize) -> Vec<String> {
    notes(w, i).messages.iter().map(|m| format!("{:?}", m.content)).collect()
}

fn delivery(w: &mut World, i: usize) -> Option<Delivery> {
    notes(w, i).messages.last().unwrap().delivery
}

#[test]
fn notes_reach_all_devices_of_the_person_and_nobody_else() {
    for attic in [false, true] {
        let (mut w, _) = pair_with_words(attic);
        assert!(notes(&mut w, 0).messages.is_empty());
        note(&mut w, 0, "written alone");
        assert_eq!(
            delivery(&mut w, 0),
            Some([Delivery::Waiting, Delivery::InAttic][usize::from(attic)])
        );

        // A new device gets the old ones too.
        let desk = w.add_client();
        join(&mut w, 0, desk, false);
        note(&mut w, desk, "from the desk");
        // At once, before the devices say anything more to each other.
        assert_eq!(delivery(&mut w, 0), Some(Delivery::Delivered));
        w.run(2);
        let all = [text("written alone"), text("from the desk")];
        assert_eq!((texts(&mut w, 0), texts(&mut w, desk)), (all.to_vec(), all.to_vec()));
        assert_eq!(delivery(&mut w, desk), Some(Delivery::Delivered));
        assert!(notes(&mut w, 0).messages.iter().all(|m| m.mine));
        assert_eq!((notes(&mut w, 0).unread, notes(&mut w, 0).here), (0, false));

        // They are no conversation with the friend, and the friend has only their own.
        assert_eq!(w.see(0).conversations.len(), 1);
        assert!(w.texts(0).is_empty() && w.texts(1).is_empty());
        assert!(texts(&mut w, 1).is_empty());

        // All of it is there after a restart.
        w.on(0);
        assert_eq!(texts(&mut w, 0), all);
        w.on(desk);
        assert_eq!(delivery(&mut w, desk), Some(Delivery::Delivered));
    }
}

#[test]
fn the_attic_brings_notes_to_a_device_that_was_off() {
    let (mut w, _) = pair_with_words(true);
    let desk = w.add_client();
    join(&mut w, 0, desk, false);
    w.off(desk);
    note(&mut w, 0, "for later");
    assert_eq!(delivery(&mut w, 0), Some(Delivery::InAttic));
    w.off(0);
    w.on(desk);
    w.run(3);
    assert_eq!(texts(&mut w, desk), [text("for later")]);
    assert_eq!(w.see(desk).attic, Attic::Connected);
    assert!(w.pushes.is_empty(), "nobody gets told about their own notes");
}

#[test]
fn a_deleted_note_is_gone_everywhere() {
    let (mut w, _) = pair_with_words(false);
    let desk = w.add_client();
    join(&mut w, 0, desk, false);
    note(&mut w, 0, "oops");
    let (conversation, message) = (notes(&mut w, 0).id, notes(&mut w, 0).messages[0].id);
    // Also from the other device: it is the same person.
    w.tell(desk, Command::Delete { conversation, message });
    for i in [0, desk] {
        assert_eq!(texts(&mut w, i), [format!("{:?}", Content::Deleted)]);
    }
}

#[test]
fn files_in_notes_reach_the_other_device() {
    for (picture, size, route) in [
        (true, 300_000, Route::Relay),
        (false, 300_000, Route::Relay),
        (false, 6_000_000, Route::Direct),
    ] {
        let (mut w, _) = pair_with_words(false);
        let bytes = vec![7; size];
        let id = notes(&mut w, 0).id;
        w.choose_for(0, id, 1, "a", picture, size);
        let mut rest = bytes.as_slice();
        while w.read_on(0, &mut rest) {}
        w.settle();
        let file = |w: &mut World, i| match &notes(w, i).messages[0].content {
            Content::File(file) => file.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(file(&mut w, 0).out, None, "there is no other device to wait for");
        let desk = w.add_client();
        join(&mut w, 0, desk, false);
        w.set_route(route);
        w.run(3);
        let message = notes(&mut w, desk).messages[0].id;
        if !picture {
            assert_eq!(file(&mut w, desk).state, FileState::Offered);
            w.tell(desk, Command::GetFile { conversation: id, message });
        }
        w.run(5);
        assert_eq!((file(&mut w, desk).state, file(&mut w, 0).out), (FileState::Here, None));

        w.off(desk);
        w.choose_for(0, id, 2, "b", false, 10);
        let mut rest = &bytes[..10];
        while w.read_on(0, &mut rest) {}
        let Content::File(second) = &notes(&mut w, 0).messages[1].content.clone() else { panic!() };
        assert_eq!(second.out, Some(FileOut::WhenBothHere));
    }
}

#[test]
fn a_removed_device_gets_no_more_notes() {
    let (mut w, words) = pair_with_words(true);
    let lost = w.add_client();
    join(&mut w, 0, lost, false);
    note(&mut w, 0, "before");
    let devices = vec![w.peer(lost).device.0];
    w.tell(0, Command::RemoveDevices { devices, words });
    note(&mut w, 0, "after");
    w.run(5);
    assert_eq!(texts(&mut w, lost), [text("before")]);
}

#[test]
fn a_device_name_is_the_same_on_all_devices() {
    let (mut w, _) = pair_with_words(true);
    let desk = w.add_client();
    join(&mut w, 0, desk, false);
    let names = |w: &mut World, i: usize| {
        let mut all: Vec<_> =
            w.see(i).devices.iter().map(|d| (d.id, d.label.clone(), d.kind.clone())).collect();
        all.sort();
        all
    };
    let id = |w: &mut World, i: usize| w.see(i).devices.iter().find(|d| d.this_one).unwrap().id;
    let (first, second) = (id(&mut w, 0), id(&mut w, desk));
    let label = |w: &mut World, i: usize, of: [u8; 32]| {
        w.see(i).devices.iter().find(|d| d.id == of).unwrap().label.clone()
    };
    let kind = w.see(0).devices.iter().find(|d| d.id == second).unwrap().kind.clone();
    w.tell(0, Command::NameDevice { device: second, name: " Attic desk ".into() });
    w.run(2);
    assert_eq!(label(&mut w, desk, second), "Attic desk");

    // Both change it while they are apart, and agree afterwards.
    w.off(desk);
    w.tell(0, Command::NameDevice { device: first, name: "Pocket".into() });
    w.off(0);
    w.on(desk);
    w.tell(desk, Command::NameDevice { device: first, name: "Phone".into() });
    w.on(0);
    w.run(5);
    assert_eq!(names(&mut w, 0), names(&mut w, desk));
    assert!(["Pocket", "Phone"].contains(&label(&mut w, 0, first).as_str()));

    // Without a name it is its kind again, also after a restart.
    w.tell(desk, Command::NameDevice { device: second, name: String::new() });
    w.run(2);
    w.on(0);
    assert_eq!(label(&mut w, 0, second), kind);
}

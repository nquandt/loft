//! Which devices ring, and who gets the call.

use loft_client::{CallEvent, Command};
use loft_net::CallSignal;

use crate::world::World;

const CALL: [u8; 16] = [7; 16];

/// Kim (0) and Sam, who has two devices (1 and 2). All are here.
fn friends() -> World {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    let words = w.create(1, "Sam");
    w.meet(0, 1);
    w.set_direct(true);
    let desk = w.add_client();
    let link = Some(w.see(1).device_link);
    w.tell(desk, Command::AddThisDevice { words, attic_link: link, device_label: "desk".into() });
    w.run(20);
    assert_eq!(w.texts(desk), w.texts(1));
    w
}

fn ring(w: &mut World, from: usize) {
    let conversation = w.talk(from).id;
    w.tell(from, Command::Ring { conversation, call: CALL });
    w.settle();
}

fn signal(w: &mut World, from: usize, signal: CallSignal) {
    w.tell(from, Command::CallSignal { call: CALL, signal });
    w.settle();
}

/// What each program was told since the last time, in short.
fn told(w: &mut World) -> Vec<(usize, String)> {
    let mut all: Vec<_> = w
        .calls
        .drain(..)
        .map(|(who, event)| {
            let text = match event {
                CallEvent::Rings { name, .. } => format!("{name} rings"),
                CallEvent::Signal { signal: CallSignal::Offer(_), .. } => "offer".into(),
                CallEvent::Signal { signal: CallSignal::Answer(_), .. } => "answer".into(),
                CallEvent::Signal { signal: CallSignal::End(why), .. } => format!("end: {why}"),
                other => format!("{other:?}"),
            };
            (who, text)
        })
        .collect();
    all.sort();
    all
}

fn list(items: &[(usize, &str)]) -> Vec<(usize, String)> {
    items.iter().map(|(who, text)| (*who, text.to_string())).collect()
}

#[test]
fn the_first_device_that_answers_gets_the_call() {
    let mut w = friends();
    ring(&mut w, 0);
    assert_eq!(told(&mut w), list(&[(1, "Kim rings"), (2, "Kim rings")]));
    signal(&mut w, 2, CallSignal::Offer("sdp".into()));
    assert_eq!(told(&mut w), list(&[(0, "offer"), (1, "end: elsewhere")]));
    signal(&mut w, 0, CallSignal::Answer("sdp".into()));
    assert_eq!(told(&mut w), list(&[(2, "answer")]));
    // Voice goes to that device only, and only from it.
    let frame = [7, 7, 7, 7, 0, 0, 0, 0, 1];
    let device = |w: &World, i: usize| w.peer(i).device;
    assert_eq!(w.clients[0].core.voice_to(&frame), Some(device(&w, 2)));
    assert!(w.clients[0].core.hears(device(&w, 2), &frame));
    assert!(!w.clients[0].core.hears(device(&w, 1), &frame));
    assert!(!w.clients[0].core.hears(device(&w, 2), &[8; 9]));
    signal(&mut w, 0, CallSignal::End("hung up".into()));
    assert_eq!(told(&mut w), list(&[(2, "end: hung up")]));
    assert_eq!(w.clients[0].core.voice_to(&frame), None);
}

#[test]
fn declining_on_one_device_stops_all() {
    let mut w = friends();
    ring(&mut w, 0);
    told(&mut w);
    signal(&mut w, 1, CallSignal::End("declined".into()));
    assert_eq!(told(&mut w), list(&[(0, "end: declined"), (2, "end: elsewhere")]));
}

#[test]
fn a_device_without_a_microphone_does_not_end_the_call_for_the_others() {
    let mut w = friends();
    ring(&mut w, 0);
    told(&mut w);
    signal(&mut w, 1, CallSignal::End("no microphone".into()));
    assert_eq!(told(&mut w), list(&[]));
    signal(&mut w, 2, CallSignal::End("no microphone".into()));
    assert_eq!(told(&mut w), list(&[(0, "end: no microphone")]));
}

#[test]
fn giving_up_stops_the_ringing() {
    let mut w = friends();
    ring(&mut w, 0);
    told(&mut w);
    signal(&mut w, 0, CallSignal::End("no answer".into()));
    assert_eq!(told(&mut w), list(&[(1, "end: no answer"), (2, "end: no answer")]));
}

#[test]
fn a_call_to_someone_who_is_away_ends_at_once() {
    let mut w = friends();
    w.off(1);
    w.off(2);
    w.run(2);
    ring(&mut w, 0);
    assert_eq!(told(&mut w), list(&[(0, "end: not here")]));
}

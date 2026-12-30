//! A device joins with a code and a yes on another device, without the 24 words.

use loft_client::{AddState, Attic, Command, Content, Stage};
use loft_data::{DeviceId, ListedDevice, RoomId, SealKey, SecretKey};
use loft_net::{ConnectionKey, Message, Peer};
use loft_people::{AddMessage, End, Link, Scanned};

use crate::text;
use crate::world::World;

/// Kim and Sam, who have met. Everyone reaches everyone.
fn pair(attic: bool) -> World {
    pair_with_words(attic).0
}

pub fn pair_with_words(attic: bool) -> (World, String) {
    let mut w = World::new(2);
    w.direct = true;
    let words = w.create(0, "Kim");
    if attic {
        w.claim(0);
    } else {
        w.attic_off();
    }
    w.create(1, "Sam");
    w.meet(0, 1);
    (w, words)
}

fn show(w: &mut World, i: usize) -> String {
    w.tell(i, Command::ShowAddCode { device_label: format!("d{i}") });
    let AddState::Code(link) = w.see(i).adding else { panic!("{:?}", w.see(i).adding) };
    link
}

fn scan(w: &mut World, i: usize, link: &str) {
    w.tell(i, open(link, i, true));
}

fn open(link: &str, i: usize, sure: bool) -> Command {
    Command::UseAddLink { link: link.into(), device_label: format!("d{i}"), sure }
}

fn words(w: &mut World, i: usize) -> Option<[String; 3]> {
    match w.see(i).adding {
        AddState::Compare { words, .. } => Some(words),
        _ => None,
    }
}

fn ended(w: &mut World, i: usize) -> String {
    match w.see(i).adding {
        AddState::Ended(why) => why,
        other => panic!("client {i}: {other:?}"),
    }
}

/// `old` lets a fresh client in. `shows` says who shows the code.
pub fn join(w: &mut World, old: usize, new: usize, new_shows: bool) {
    let (shows, scans) = if new_shows { (new, old) } else { (old, new) };
    let link = show(w, shows);
    scan(w, scans, &link);
    assert!(words(w, old).is_some());
    assert_eq!(words(w, old), words(w, new));
    if new_shows {
        w.tell(new, Command::AnswerAdding(true));
    }
    assert_eq!(w.see(new).stage, Stage::Welcome, "not before the yes");
    w.tell(old, Command::AnswerAdding(true));
    w.run(2);
    assert_eq!(w.see(new).stage, Stage::Ready);
}

#[test]
fn a_device_joins_whoever_shows_the_code_with_and_without_an_attic() {
    for (attic, new_shows) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut w = pair(attic);
        w.say(0, "old");
        w.say(1, "reply");
        let new = w.add_client();
        join(&mut w, 0, new, new_shows);
        let seen = w.see(new);
        assert_eq!((seen.my_name.as_str(), seen.devices.len(), seen.problem), ("Kim", 2, None));
        assert_eq!(seen.adding, AddState::None);
        assert_eq!(w.see(0).adding, AddState::Added);
        assert_eq!(w.texts(new), [text("old"), text("reply")]);
        assert_eq!(seen.attic, if attic { Attic::Connected } else { Attic::None });
        assert_eq!(seen.owns_attic, attic);

        // It writes, reads, and finds the others when the first device is away.
        w.say(new, "from the new one");
        w.off(0);
        w.on(new);
        w.on(1);
        w.run(3);
        w.say(1, "to both");
        w.run(2);
        assert_eq!(w.texts(new).len(), 4);
        w.on(0);
        w.run(3);
        assert_eq!((w.texts(0), w.texts(1)), (w.texts(new), w.texts(new)));
        assert_eq!(w.see(0).devices.len(), 2);

        // The new one can let in the next, while the first one is away.
        w.off(0);
        let third = w.add_client();
        join(&mut w, new, third, !new_shows);
        w.say(third, "third");
        w.on(0);
        w.run(3);
        for i in 0..4 {
            assert_eq!(w.texts(i).len(), 5, "client {i}");
            assert!(!w.texts(i).contains(&format!("{:?}", Content::Locked)));
        }
        for i in [0, new, third] {
            assert_eq!(w.see(i).devices.len(), 3, "client {i}");
        }
    }
}

#[test]
fn neither_the_words_nor_what_comes_from_them_reach_the_new_device() {
    let mut w = World::new(1);
    w.direct = true;
    w.attic_off();
    let words = loft_people::Words::parse(&w.create(0, "Kim")).unwrap();
    let new = w.add_client();
    join(&mut w, 0, new, false);
    let secrets = [words.entropy(), words.recovery_secret(), words.approval_key().seed()];
    for disk in [&w.clients[0].disk, &w.clients[new].disk] {
        for (key, value) in disk {
            for secret in &secrets {
                assert!(!value.windows(32).any(|part| part == secret), "{key:?}");
            }
        }
    }
}

#[test]
fn an_attic_alone_brings_the_history_to_a_device_that_was_let_in() {
    let mut w = pair(true);
    w.say(0, "old");
    let new = w.add_client();
    let link = show(&mut w, 0);
    scan(&mut w, new, &link);
    w.tell(0, Command::AnswerAdding(true));
    // Everything between the two devices ends here. The attic has the rest.
    w.set_direct(false);
    w.off(0);
    w.run(5);
    assert_eq!(w.see(new).stage, Stage::Ready);
    assert_eq!(w.texts(new), [text("old")]);
    w.say(new, "hello");
    assert_eq!(w.texts(1), [text("old"), text("hello")]);
}

#[test]
fn two_devices_are_let_in_at_the_same_moment() {
    let mut w = pair(false);
    w.say(0, "old");
    let second = w.add_client();
    join(&mut w, 0, second, false);
    // Kim's two devices do not see each other, and each lets one in.
    let (a, b) = (w.add_client(), w.add_client());
    w.off(second);
    w.off(1);
    join(&mut w, 0, a, false);
    w.off(0);
    w.off(a);
    w.on(second);
    join(&mut w, second, b, true);
    for i in 0..5 {
        w.on(i);
    }
    w.run(8);
    for i in [0, second, a, b] {
        w.say(i, &format!("from {i}"));
        w.run(1);
    }
    w.sent = 0;
    w.run(10);
    assert!(w.sent < 60, "{} messages while nothing happens", w.sent);
    for i in 0..5 {
        assert_eq!(w.texts(i).len(), 5, "client {i}");
        if i != 1 {
            assert_eq!(w.see(i).devices.len(), 4, "client {i}");
        }
    }
}

#[test]
fn a_device_from_the_words_and_one_from_a_code_both_stay() {
    let mut w = World::new(1);
    w.direct = true;
    w.attic_off();
    let words = w.create(0, "Kim");
    let second = w.add_client();
    join(&mut w, 0, second, false);
    // The words read the list of the first device while the second one lets in another.
    let (coded, worded) = (w.add_client(), w.add_client());
    w.off(0);
    join(&mut w, second, coded, false);
    w.off(second);
    w.off(coded);
    w.on(0);
    let link = Some(w.see(0).device_link);
    let device_label = "words".into();
    w.tell(worded, Command::AddThisDevice { words, attic_link: link, device_label });
    w.run(20);
    assert_eq!(w.see(worded).stage, Stage::Ready);
    w.on(second);
    w.on(coded);
    w.run(8);
    for i in 0..4 {
        assert_eq!(w.see(i).devices.len(), 4, "client {i}");
        assert_eq!(w.see(i).my_name, "Kim");
    }
}

#[test]
fn a_no_on_either_side_adds_nobody() {
    for new_shows in [false, true] {
        for who_says_no in [0, 2] {
            let mut w = pair(false);
            let new = w.add_client();
            let (shows, scans) = if new_shows { (new, 0) } else { (0, new) };
            let link = show(&mut w, shows);
            scan(&mut w, scans, &link);
            w.tell(who_says_no, Command::AnswerAdding(false));
            w.run(3);
            assert!(ended(&mut w, who_says_no).starts_with("You said no"));
            assert!(ended(&mut w, 2 - who_says_no).contains("said no"));
            assert_eq!((w.see(new).stage, w.see(0).devices.len()), (Stage::Welcome, 1));
            // The next try works.
            join(&mut w, 0, new, new_shows);
        }
    }
}

/// Someone saw the code of a new device and answers first, as if they were the person.
#[test]
fn a_new_device_is_not_taken_by_someone_who_saw_its_code() {
    let mut w = pair(false);
    let new = w.add_client();
    let link = show(&mut w, new);
    scan(&mut w, 1, &link);
    w.tell(1, Command::AnswerAdding(true));
    w.run(3);
    assert_eq!(w.see(new).stage, Stage::Welcome, "the new device asks its person");
    scan(&mut w, 0, &link);
    assert!(ended(&mut w, 0).contains("already used"));
    w.tell(new, Command::AnswerAdding(false));
    assert_eq!(w.see(new).stage, Stage::Welcome);

    // A link that someone sent, and that was only opened, asks too.
    let link = show(&mut w, 1);
    w.tell(new, open(&link, new, false));
    w.tell(1, Command::AnswerAdding(true));
    w.run(3);
    assert_eq!(w.see(new).stage, Stage::Welcome);
}

#[test]
fn a_leaked_code_is_not_enough() {
    let mut w = pair(false);
    let (new, eve) = (w.add_client(), w.add_client());
    let link = show(&mut w, 0);
    // Eve was faster. The two screens that Kim compares do not show the same.
    scan(&mut w, eve, &link);
    scan(&mut w, new, &link);
    assert!(words(&mut w, 0).is_some() && words(&mut w, new).is_none());
    assert!(ended(&mut w, new).contains("already used"));
    w.tell(0, Command::AnswerAdding(false));
    w.run(3);
    assert_eq!((w.see(0).devices.len(), w.see(eve).stage), (1, Stage::Welcome));
    // The same code does not work a second time.
    scan(&mut w, eve, &link);
    assert!(ended(&mut w, eve).contains("already used"));
}

/// What a device hears before the yes, with the code and without.
#[test]
fn before_the_yes_nobody_learns_who_shows_the_code() {
    let mut w = pair(true);
    let link = show(&mut w, 0);
    let Some(Link::Add(link)) = Link::parse(&link) else { panic!() };
    let core = &mut w.clients[0].core;
    let me =
        End { device: core.device_key().device(), connection: core.connection_secret().public().0 };
    core.take_effects();
    let eve = SecretKey::from_seed([9; 32]).device();
    let end = End { device: eve, connection: [8; 32] };
    core.connected(Peer { device: eve, connection_key: ConnectionKey(end.connection) }, w.now);
    let new = ListedDevice { device: eve, seal_key: SealKey([7; 32]), label: "Mac".into() };
    let mut scanned = Scanned::new(link, end, Some(new), [6; 32]);
    let mut said = Vec::new();
    let mut next = Some(scanned.ask(me));
    while let Some(message) = next.take() {
        let bytes = message.to_bytes().unwrap();
        core.message(eve, Message::AddDevice(bytes), w.now);
        for (to, message) in core.take_effects().sends {
            assert_eq!(to, eve);
            let Message::AddDevice(bytes) = message else { panic!("it hears {message:?}") };
            let answer = AddMessage::from_bytes(&bytes).unwrap();
            if let AddMessage::Answer { random, new } = &answer {
                assert_eq!(*new, None);
                next = scanned.answered(me, *random, new).map(|(reveal, _)| reveal);
            }
            said.push(answer);
        }
    }
    // It then acts as if it were in.
    for message in [
        Message::AddDevice(AddMessage::Again.to_bytes().unwrap()),
        Message::Have { rooms: vec![(RoomId(w.talk(0).id.0), Default::default())] },
    ] {
        w.clients[0].core.message(eve, message, w.now);
    }
    w.clients[0].core.tick(w.now + 1000);
    let more = w.clients[0].core.take_effects().sends;
    assert!(more.iter().all(|(to, _)| *to != eve), "{more:?}");
    assert_eq!(said.len(), 1);
    assert!(matches!(w.see(0).adding, AddState::Compare { .. }));
}

#[test]
fn old_wrong_and_unreachable_codes_say_why() {
    let mut w = pair(false);
    let new = w.add_client();
    let link = show(&mut w, 0);
    let own = link.clone();
    w.run(11 * 60);
    let AddState::Code(fresh) = w.see(0).adding else { panic!() };
    assert_ne!(fresh, link, "a page that stays open shows a new code");
    scan(&mut w, new, &link);
    assert!(ended(&mut w, new).contains("too old"));
    scan(&mut w, 1, &fresh);
    assert!(ended(&mut w, 1).contains("already use loft"));
    scan(&mut w, 0, &own);
    assert!(ended(&mut w, 0).contains("this device"));
    let other = w.add_client();
    let link = show(&mut w, other);
    scan(&mut w, new, &link);
    assert!(ended(&mut w, new).contains("new device too"));
    scan(&mut w, new, "https://loft.example/#i=abc");
    assert!(ended(&mut w, new).contains("not a code"));

    // The page was closed, or the app.
    let link = show(&mut w, 0);
    w.tell(0, Command::StopAddCode);
    scan(&mut w, new, &link);
    assert!(ended(&mut w, new).contains("too old"));
    let link = show(&mut w, 0);
    w.on(0);
    scan(&mut w, new, &link);
    assert!(ended(&mut w, new).contains("too old"));
    let link = show(&mut w, 0);
    w.off(0);
    scan(&mut w, new, &link);
    assert_eq!(w.see(new).adding, AddState::Waiting);
    w.run(45);
    assert!(ended(&mut w, new).contains("could not reach"));

    // Nobody answers for ten minutes.
    w.on(0);
    let link = show(&mut w, 0);
    scan(&mut w, new, &link);
    w.run(11 * 60);
    assert!(ended(&mut w, 0).contains("10 minutes"));
    assert!(ended(&mut w, new).contains("too old"));
    assert_eq!(w.see(0).devices.len(), 1);
}

/// Someone takes the code and then says nothing. The page goes on with a new one.
#[test]
fn a_greeting_that_stops_halfway_does_not_block_the_page() {
    let mut w = pair(false);
    let first = show(&mut w, 0);
    let Some(Link::Add(link)) = Link::parse(&first) else { panic!() };
    let eve = DeviceId([9; 32]);
    let end = End { device: eve, connection: [8; 32] };
    let core = &mut w.clients[0].core;
    let me =
        End { device: core.device_key().device(), connection: core.connection_secret().public().0 };
    core.connected(Peer { device: eve, connection_key: ConnectionKey(end.connection) }, w.now);
    let new = ListedDevice { device: eve, seal_key: SealKey([7; 32]), label: "Mac".into() };
    let ask = Scanned::new(link, end, Some(new), [6; 32]).ask(me);
    core.message(eve, Message::AddDevice(ask.to_bytes().unwrap()), w.now);
    w.run(20);
    let new = w.add_client();
    assert_ne!(AddState::Code(first), w.see(0).adding);
    join(&mut w, 0, new, false);
}

/// Each side closes at each step, and each message on the way can be the last one.
#[test]
fn closing_in_the_middle_leaves_nothing_half_done() {
    let mut joined = 0;
    for new_shows in [false, true] {
        for closes in [0, 2] {
            for steps in 0..14 {
                let mut w = pair(false);
                w.say(0, "old");
                let new = w.add_client();
                let (shows, scans) = if new_shows { (new, 0) } else { (0, new) };
                let link = show(&mut w, shows);
                w.tell_only(scans, open(&link, scans, true));
                let mut answered = [false; 2];
                for step in 0..60 {
                    if step == steps {
                        w.on(closes);
                    }
                    for (i, done) in [0, new].into_iter().zip(&mut answered) {
                        if words(&mut w, i).is_some() && !*done {
                            *done = true;
                            w.tell_only(i, Command::AnswerAdding(true));
                        }
                    }
                    w.step();
                }
                w.run(50);
                let case = format!("new shows: {new_shows}, {closes} closes after {steps}");
                if w.see(new).stage == Stage::Ready {
                    joined += 1;
                    assert_eq!(w.texts(new), [text("old")], "{case}");
                } else {
                    // Then both sides know it, and a new try works.
                    assert!(words(&mut w, new).is_none(), "{case}: {:?}", w.see(new).adding);
                    w.tell(0, Command::StopAddCode);
                    w.tell(new, Command::StopAddCode);
                    let link = show(&mut w, shows);
                    scan(&mut w, scans, &link);
                    // The first try may have come far enough on the old device. Then no second yes
                    // is needed there.
                    w.tell(new, Command::AnswerAdding(true));
                    w.tell(0, Command::AnswerAdding(true));
                    w.run(2);
                    assert_eq!(w.see(new).stage, Stage::Ready, "{case}");
                }
                w.run(2);
                w.say(new, "in");
                assert_eq!((w.texts(1).len(), w.see(0).devices.len()), (2, 2), "{case}");
            }
        }
    }
    assert!(joined > 25, "only {joined} got in at once");
}

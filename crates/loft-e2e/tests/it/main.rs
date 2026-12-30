mod calls;
mod files;
mod real;
mod unusual;
mod world;

use loft_client::{Command, Content, Delivery, InviteState, Stage, read_push};
use loft_net::{Message, PushSubscription};
use world::World;

/// Kim owns the attic and has met Sam.
fn friends() -> World {
    let mut w = World::new(2);
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.meet(0, 1);
    w
}

fn text(s: &str) -> String {
    format!("{:?}", Content::Text(s.into()))
}

#[test]
fn two_people_meet_and_talk() {
    let mut w = friends();
    assert_eq!((w.talk(0).name.as_str(), w.talk(1).name.as_str()), ("Sam", "Kim"));
    assert!(w.see(0).invites.is_empty() && w.see(1).invites.is_empty());
    w.say(0, "hello");
    w.say(1, "hi!");
    assert_eq!(w.texts(0), [text("hello"), text("hi!")]);
    assert_eq!(w.texts(0), w.texts(1));
    assert_eq!(w.talk(1).unread, 1);
    let id = w.talk(1).id;
    w.tell(1, Command::MarkRead(id));
    assert_eq!(w.talk(1).unread, 0);
    assert_eq!((w.see(0).problem, w.see(1).problem), (None, None));
}

#[test]
fn a_message_reaches_someone_who_was_off() {
    let mut w = friends();
    w.off(1);
    w.say(0, "are you there?");
    assert_eq!(w.talk(0).messages[0].delivery, Some(Delivery::InAttic));
    w.off(0);
    w.on(1);
    w.settle();
    assert_eq!(w.texts(1), [text("are you there?")]);
    w.off(1);
    w.on(0);
    w.settle();
    assert_eq!(w.talk(0).messages[0].delivery, Some(Delivery::Delivered));
}

#[test]
fn restarts_lose_nothing_and_repeat_nothing() {
    let mut w = friends();
    w.say(0, "one");
    w.off(0);
    w.off(1);
    w.on(0);
    w.on(1);
    w.attic_on();
    w.settle();
    w.say(1, "two");
    assert_eq!(w.texts(0), [text("one"), text("two")]);
    assert_eq!(w.texts(1), w.texts(0));
}

#[test]
fn without_the_attic_messages_wait_or_go_directly() {
    let mut w = friends();
    w.attic_off();
    w.say(0, "later");
    assert_eq!(w.talk(0).messages[0].delivery, Some(Delivery::Waiting));
    assert!(w.talk(1).messages.is_empty());
    w.direct = true;
    w.settle();
    assert_eq!(w.texts(1), [text("later")]);
    assert_eq!(w.talk(0).messages[0].delivery, Some(Delivery::Delivered));
    assert!(w.talk(0).here);
}

#[test]
fn a_second_device_gets_everything_even_with_the_first_one_off() {
    for person in [0, 1] {
        let mut w = World::new(2);
        let words = [w.create(0, "Kim"), w.create(1, "Sam")];
        w.claim(0);
        w.meet(0, 1);
        w.say(0, "old");
        w.say(1, "older reply");
        w.off(person);
        let new = w.add_client();
        w.tell(
            new,
            Command::AddThisDevice {
                words: words[person].clone(),
                attic_link: Some(attic_link(&w)),
                device_label: "desk".into(),
            },
        );
        w.run(8);
        let seen = w.see(new);
        assert_eq!(
            (seen.stage, seen.problem, seen.devices.len()),
            (Stage::Ready, None, 2),
            "person {person}"
        );
        assert_eq!(w.texts(new), [text("old"), text("older reply")]);

        w.say(new, "from the new device");
        w.on(person);
        w.run(3);
        assert_eq!(w.texts(person).len(), 3);
        assert_eq!(w.see(person).devices.len(), 2);
        assert!(w.talk(person).messages[2].mine);
        w.say(1 - person, "to both");
        for i in 0..3 {
            assert_eq!(w.texts(i).len(), 4, "client {i}");
        }
        // Everything also opens after a restart, without the recovery words.
        w.on(new);
        w.settle();
        assert_eq!(w.texts(new).len(), 4);
        assert!(!w.texts(new).contains(&format!("{:?}", Content::Locked)));
    }
}

/// Any link that names the attic is enough for a new device.
fn attic_link(w: &World) -> String {
    let link = loft_link(w.attic.connection_secret().public().0);
    format!("https://loft.example/#a={link}")
}

fn loft_link(attic: [u8; 32]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = [attic, [0; 32]].concat();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
        }
    }
    out
}

#[test]
fn deleting_removes_a_message_for_both_and_only_the_author_can() {
    let mut w = friends();
    w.say(0, "oops");
    let (conversation, message) = (w.talk(0).id, w.talk(0).messages[0].id);
    w.tell(1, Command::Delete { conversation, message });
    assert_eq!(w.texts(0), [text("oops")]);
    w.tell(0, Command::Delete { conversation, message });
    for i in [0, 1] {
        assert_eq!(w.texts(i), [format!("{:?}", Content::Deleted)]);
    }
}

#[test]
fn different_words_add_nobody() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(1, Command::OpenLink(link));
    w.run(12);
    let invite = w.see(0).invites[0].id;
    w.tell(0, Command::WordsMatch { invite, matches: false });
    w.run(6);
    assert!(matches!(w.see(1).invites[0].state, InviteState::Ended(_)));
    assert!(w.see(0).conversations.is_empty() && w.see(1).conversations.is_empty());
}

#[test]
fn an_invite_survives_restarts_at_every_moment() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(1, Command::OpenLink(link));
    for i in [1, 0, 1, 0] {
        w.run(3);
        w.on(i);
    }
    w.run(9);
    let invite = w.see(0).invites[0].clone();
    assert!(matches!(invite.state, InviteState::Compare { .. }), "{:?}", invite.state);
    w.tell(0, Command::WordsMatch { invite: invite.id, matches: true });
    w.on(0);
    w.on(1);
    w.run(9);
    w.say(1, "made it");
    assert_eq!(w.texts(0), [text("made it")]);
}

#[test]
fn a_sleeping_phone_gets_a_push_that_it_can_read() {
    let mut w = friends();
    let push = Command::EnablePush {
        endpoint: "https://push.example".into(),
        p256dh: vec![],
        auth: vec![],
        vapid_private: vec![],
    };
    w.tell(1, push);
    w.say(0, "you are here");
    w.run(8);
    assert!(w.pushes.is_empty(), "a device that confirms gets no push");
    w.off(1);
    w.say(0, "wake up");
    w.run(1);
    let [push] = w.pushes.as_slice() else { panic!("{} pushes", w.pushes.len()) };
    let disk = &w.clients[1].disk;
    let mut reading =
        std::pin::pin!(read_push(&push.payload, |key| std::future::ready(disk.get(&key).cloned())));
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let std::task::Poll::Ready(Some(notice)) = reading.as_mut().poll(&mut context) else {
        panic!("not readable")
    };
    assert_eq!((notice.title.as_str(), notice.text.as_str()), ("Kim", "wake up"));
}

#[test]
fn a_stranger_gets_nothing_from_the_attic() {
    let mut w = friends();
    w.say(0, "secret");
    let eve = w.add_client();
    w.create(eve, "Eve");
    w.tell(eve, Command::OpenLink(attic_link(&w)));
    w.run(5);
    assert_eq!(w.see(eve).problem.as_deref(), Some("This attic already belongs to someone."));
    let before = w.attic_disk.len();
    let room = loft_data::RoomId(w.talk(0).id.0);
    let device = w.clients[eve].core.device_key().device();
    let sub = PushSubscription {
        endpoint: String::new(),
        p256dh: vec![],
        auth: vec![],
        vapid_private: vec![],
    };
    w.attic.take_effects();
    w.attic.message(device, Message::Have { rooms: vec![(room, Default::default())] }, w.now);
    w.attic.message(device, Message::PushSubscription(Some(sub)), w.now);
    let entry = w.clients[0].disk.iter().find(|(k, _)| k.starts_with(b"e/")).unwrap().1.clone();
    let entries = vec![postcard::from_bytes(&entry).unwrap()];
    w.attic.message(device, Message::Entries { room, entries }, w.now);
    assert!(w.attic.take_effects().sends.is_empty());
    assert_eq!(w.attic_disk.len(), before);
}

#[test]
fn a_long_absence_and_writing_at_the_same_time_end_equal() {
    let mut w = friends();
    w.attic_off();
    for i in 0..300 {
        w.say(i % 2, &format!("message {i}"));
    }
    w.sent = 0;
    w.attic_on();
    w.run(2);
    assert_eq!(w.texts(0).len(), 300);
    assert_eq!(w.texts(0), w.texts(1));
    assert!(w.sent < 100, "{} messages for one catch-up", w.sent);
}

/// Devices and the attic crash, restart and lose what was on its way, at any moment.
#[test]
fn chaos_loses_nothing() {
    let mut joined_runs = 0;
    // `LOFT_SEEDS` runs more of them.
    let seeds = std::env::var("LOFT_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(12u64);
    for seed in 1..=seeds {
        let mut w = World::new(2);
        let words = w.create(0, "Kim");
        w.claim(0);
        w.create(1, "Sam");
        w.meet(0, 1);
        w.direct = seed % 2 == 0;
        w.add_client();
        w.tell_only(
            2,
            Command::AddThisDevice {
                words,
                attic_link: Some(attic_link(&w)),
                device_label: "desk".into(),
            },
        );
        let mut state = seed;
        let mut random = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let mut said = 0;
        for _ in 0..120 {
            let i = random(3) as usize;
            match random(12) {
                0 => w.off(i),
                1 | 2 => w.on(i),
                3 => w.attic_off(),
                4 | 5 => w.attic_on(),
                6 => w.run(random(4)),
                7..9 => {
                    for _ in 0..random(12) {
                        w.step();
                    }
                }
                _ => {
                    let talk = w.see(i).conversations.first().map(|c| c.id);
                    if let (true, Some(conversation)) = (w.clients[i].on, talk) {
                        // A new device can write only once it has the key.
                        said += 1;
                        let before = w.see(i).conversations[0].messages.len();
                        w.tell_only(i, Command::Send { conversation, text: format!("{said}") });
                        if w.see(i).conversations[0].messages.len() == before {
                            said -= 1;
                        }
                    }
                }
            }
        }
        w.attic_on();
        for i in 0..3 {
            w.on(i);
        }
        w.run(60);
        // The new device may have given up while the attic was off. Then it stays out.
        let joined = w.see(2).stage == Stage::Ready;
        joined_runs += u64::from(joined);
        for i in 0..if joined { 3 } else { 2 } {
            let texts = w.texts(i);
            assert_eq!(texts.len(), said, "seed {seed}, client {i}");
            assert_eq!(texts, w.texts(0), "seed {seed}, client {i}");
            assert!(
                texts.iter().all(|t| t.starts_with("Text")),
                "seed {seed}, client {i}: {texts:?}"
            );
            assert!(
                w.talk(i)
                    .messages
                    .iter()
                    .all(|m| !m.mine || m.delivery == Some(Delivery::Delivered)),
                "seed {seed}, client {i}"
            );
        }
    }
    assert!(joined_runs * 2 > seeds, "only {joined_runs} new devices got in");
}

#[test]
fn people_who_connected_before_they_met_see_each_other() {
    let mut w = World::new(2);
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.direct = true;
    w.join(0, 1);
    w.meet(0, 1);
    w.run(3);
    assert!(w.talk(0).here && w.talk(1).here);
}

/// Two people with no attic anywhere.
fn no_attic() -> (World, String) {
    let mut w = World::new(2);
    w.attic_off();
    w.direct = true;
    let words = w.create(0, "Kim");
    w.create(1, "Sam");
    w.meet(0, 1);
    (w, words)
}

#[test]
fn two_people_meet_and_talk_without_an_attic() {
    let (mut w, _) = no_attic();
    assert_eq!((w.talk(0).name.as_str(), w.talk(1).name.as_str()), ("Sam", "Kim"));
    w.say(0, "one");
    w.say(1, "two");
    assert_eq!(w.texts(0), [text("one"), text("two")]);
    assert_eq!(w.texts(0), w.texts(1));
    assert!(w.talk(0).here && w.talk(1).here);
    // They find each other again, whoever comes back.
    for i in [0, 1] {
        w.off(i);
        w.say(1 - i, "later");
        w.on(i);
        w.run(3);
        assert_eq!(w.texts(0), w.texts(1));
        assert!(w.see(i).invites.is_empty());
    }
    assert_eq!(w.texts(0).len(), 4);
}

#[test]
fn a_name_shows_before_the_other_side_connects() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(1, Command::OpenLink(link));
    w.run(12);
    w.off(1);
    let invite = w.see(0).invites[0].id;
    w.tell(0, Command::WordsMatch { invite, matches: true });
    assert_eq!(w.talk(0).name, "Sam");
    w.on(0);
    assert_eq!(w.talk(0).name, "Sam");
}

#[test]
fn an_invite_without_an_attic_survives_restarts() {
    for restarted in [0, 1] {
        let mut w = World::new(2);
        w.attic_off();
        w.direct = true;
        w.create(0, "Kim");
        w.create(1, "Sam");
        w.tell(0, Command::Invite);
        let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
        w.off(0);
        w.tell(1, Command::OpenLink(link));
        w.run(5);
        w.on(0);
        w.run(12);
        w.on(restarted);
        w.run(12);
        let invite = w.see(0).invites[0].clone();
        assert!(matches!(invite.state, InviteState::Compare { .. }), "{:?}", invite.state);
        // Sam is away while Kim confirms.
        w.off(1);
        w.tell(0, Command::WordsMatch { invite: invite.id, matches: true });
        w.on(restarted);
        w.on(1);
        w.run(12);
        w.say(1, "made it");
        w.run(3);
        assert_eq!(w.texts(0), [text("made it")]);
    }
}

#[test]
fn different_words_without_an_attic_add_nobody() {
    let mut w = World::new(2);
    w.attic_off();
    w.direct = true;
    w.create(0, "Kim");
    w.create(1, "Sam");
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(1, Command::OpenLink(link));
    w.run(12);
    let invite = w.see(0).invites[0].id;
    w.tell(0, Command::WordsMatch { invite, matches: false });
    w.run(12);
    assert!(matches!(w.see(1).invites[0].state, InviteState::Ended(_)));
    assert!(w.see(0).conversations.is_empty() && w.see(1).conversations.is_empty());
}

#[test]
fn a_second_device_needs_no_attic() {
    let (mut w, words) = no_attic();
    w.say(0, "old");
    let new = w.add_client();
    let link = Some(w.see(0).device_link);
    let add = |link| Command::AddThisDevice {
        words: words.clone(),
        attic_link: link,
        device_label: "desk".into(),
    };
    w.tell(new, add(None));
    assert!(w.see(new).problem.is_some());
    w.tell(new, add(link));
    w.run(20);
    assert_eq!((w.see(new).my_name.as_str(), w.see(0).devices.len()), ("Kim", 2));
    assert_eq!(w.texts(new), [text("old")]);
    w.say(new, "from the desk");
    // The first device goes away. The others still find each other, also after a restart.
    w.off(0);
    w.on(new);
    w.on(1);
    w.run(5);
    w.say(1, "hello desk");
    w.run(3);
    assert_eq!(w.texts(new), [text("old"), text("from the desk"), text("hello desk")]);
    assert_eq!(w.texts(1), w.texts(new));
    w.on(0);
    w.run(5);
    assert_eq!(w.texts(0), w.texts(new));
}

#[test]
fn strangers_learn_nothing_from_a_client() {
    let (mut w, _) = no_attic();
    w.say(0, "secret");
    let eve = w.add_client();
    w.create(eve, "Eve");
    w.join(0, eve);
    w.run(20);
    assert!(w.see(eve).conversations.is_empty());
    assert!(w.clients[eve].disk.keys().all(|key| key != b"hints"), "no addresses");
}

#[test]
fn an_attic_that_comes_later_takes_everything_in() {
    let (mut w, _) = no_attic();
    w.say(0, "before");
    w.attic_on();
    w.claim(0);
    w.direct = false;
    w.off(1);
    w.say(0, "while you were away");
    w.on(1);
    w.run(8);
    w.off(0);
    assert_eq!(w.texts(1), [text("before"), text("while you were away")]);
}

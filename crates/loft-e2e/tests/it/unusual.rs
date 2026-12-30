//! Found by a review: unusual orders of events, old copies, strangers and long histories.

use crate::world::{ATTIC, World};
use crate::{attic_link, friends, text};
use loft_client::{Command, Content, Delivery, InviteState, Stage};
use loft_data::{RoomId, SignedEntry};
use loft_net::{MailboxAddress, Message};

fn add(w: &mut World, words: &str) -> usize {
    let new = w.add_client();
    let link = attic_link(w);
    w.tell_only(
        new,
        Command::AddThisDevice {
            words: words.into(),
            attic_link: Some(link),
            device_label: format!("d{new}"),
        },
    );
    new
}
fn trio() -> (World, String) {
    let mut w = World::new(2);
    let words = w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.meet(0, 1);
    (w, words)
}
fn size(m: &Message) -> usize {
    if let Message::Entries { entries, .. } = m {
        entries.iter().map(|e| postcard::to_allocvec(e).unwrap().len()).sum()
    } else {
        0
    }
}

/// Two devices are added at the same moment.
#[test]
fn two_devices_added_together() {
    let (mut w, words) = trio();
    w.say(0, "old");
    let b = add(&mut w, &words);
    let c = add(&mut w, &words);
    w.run(20);
    for i in [b, c] {
        w.say(i, &format!("from {i}"));
    }
    w.run(5);
    for i in 0..4 {
        assert_eq!(w.texts(i).len(), 3, "client {i}");
    }
}

/// ... and later a third one.
#[test]
fn a_later_device_drops_one() {
    let (mut w, words) = trio();
    add(&mut w, &words);
    add(&mut w, &words);
    w.run(20);
    add(&mut w, &words);
    w.run(20);
    for i in 0..5 {
        w.on(i);
    }
    w.run(20);
    w.say(1, "hello all");
    w.run(5);
    for i in 0..5 {
        assert_eq!(w.texts(i).len(), 1, "client {i}");
    }
}

/// The own room is longer than one batch, and a conversation is noted in a later batch. The old device is lost.
#[test]
fn recovery_is_forgotten_too_early() {
    let (mut w, words) = trio();
    w.direct = true;
    let id = w.talk(1).id;
    for n in 0..1600 {
        w.tell(1, Command::Send { conversation: id, text: format!("{n}") });
        w.tell(0, Command::MarkRead(id));
    }
    let pat = w.add_client();
    w.create(pat, "Pat");
    // like meet(), for a client with two conversations
    w.tell(0, Command::Invite);
    let link = w
        .see(0)
        .invites
        .iter()
        .find_map(|v| match &v.state {
            InviteState::Link(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    w.tell(pat, Command::OpenLink(link));
    w.run(12);
    let invite = w.see(0).invites.last().cloned().unwrap();
    w.tell(0, Command::WordsMatch { invite: invite.id, matches: true });
    w.run(6);
    w.say(pat, "important");
    w.off(0); // the phone is lost
    let new = add(&mut w, &words);
    w.run(20);
    let locked = w
        .see(new)
        .conversations
        .iter()
        .flat_map(|c| c.messages.iter())
        .filter(|m| m.content == Content::Locked)
        .count();
    assert_eq!(locked, 0);
}
fn kim(w: &World) -> loft_data::PersonId {
    // Kim's person id from the stored entries of the own room: read the first Create with one member
    for (_, v) in w.clients[0].disk.iter().filter(|(k, _)| k.starts_with(b"e/")) {
        let e = postcard::from_bytes::<SignedEntry>(v).unwrap().open().unwrap();
        if let Some(loft_data::Control::Create(c)) = loft_data::Control::from_body(&e.header().body)
            && c.members.len() == 1
        {
            return c.members[0].open().unwrap().person;
        }
    }
    panic!()
}

/// 40 characters are allowed, but another part allows only 100 bytes.
#[test]
fn long_name() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, &"名".repeat(34));
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(1, Command::OpenLink(link));
    w.run(12);
    assert!(matches!(w.see(0).invites[0].state, InviteState::Compare { .. }));
}

/// Sam, who does not own the attic, makes the link. Kim, the owner, opens it.
#[test]
fn the_other_one_invites() {
    let mut w = World::new(2);
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    let link = attic_link(&w);
    w.tell(1, Command::OpenLink(link)); // Sam only learns the attic
    w.run(3);
    w.meet(1, 0);
    w.run(600);
    let seen: Vec<_> = (0..2).map(|i| w.see(i).conversations.len()).collect();
    w.on(1);
    w.run(5);
    assert_eq!(seen, [1, 1]);
}

/// Sam adds a desktop before meeting anyone, then opens the invite there while the phone is off.
#[test]
fn invite_on_a_second_device_before_any_friend() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    let words = w.create(1, "Sam");
    let desk = w.add_client();
    let link = Some(w.see(1).device_link);
    w.tell(desk, Command::AddThisDevice { words, attic_link: link, device_label: "desk".into() });
    w.run(20);
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    w.tell(desk, Command::OpenLink(link));
    w.run(12);
    assert!(matches!(w.see(0).invites[0].state, InviteState::Compare { .. }));
}

fn push() -> Command {
    Command::EnablePush {
        endpoint: "https://push.example".into(),
        p256dh: vec![],
        auth: vec![],
        vapid_private: vec![],
    }
}
/// Sam allows notifications before the conversation exists.
#[test]
fn push_before_friendship() {
    let mut w = World::new(2);
    w.create(0, "Kim");
    w.claim(0);
    w.create(1, "Sam");
    w.tell(1, push());
    w.meet(0, 1);
    w.off(1);
    w.say(0, "wake up");
    w.run(3);
    assert!(!w.pushes.is_empty());
}

/// Kim's computer comes back from a backup and she writes before it is connected.
#[test]
fn restored_client() {
    let (mut w, words) = trio();
    let desk = add(&mut w, &words);
    w.run(10);
    w.say(desk, "one");
    let old = w.clients[desk].disk.clone();
    w.say(desk, "two");
    w.off(desk);
    w.clients[desk].disk = old;
    w.attic_off();
    w.on(desk);
    w.say(desk, "written after the restore");
    w.attic_on();
    w.run(10);
    w.say(1, "answer");
    w.say(desk, "again");
    w.run(10);
    // The old copy stops and says so, also after a restart. The others are not harmed.
    assert_eq!(w.see(desk).stage, Stage::OldCopy);
    w.on(desk);
    assert_eq!(w.see(desk).stage, Stage::OldCopy);
    assert!(w.texts(0).contains(&text("answer")) && w.texts(0).contains(&text("two")));
    assert_eq!(w.texts(0), w.texts(1));
}
/// As before, and Sam is reached directly.
#[test]
#[ignore = "known limit: see Known limits in docs/v1.md"]
fn restored_client_poisons_the_other_person() {
    let (mut w, words) = trio();
    w.direct = true;
    let desk = add(&mut w, &words);
    w.run(10);
    w.say(desk, "one");
    let old = w.clients[desk].disk.clone();
    w.off(1);
    w.say(desk, "two");
    w.off(desk);
    w.clients[desk].disk = old;
    w.attic_off();
    w.off(0);
    w.on(desk);
    w.say(desk, "after the restore");
    w.on(1);
    w.settle();
    w.off(desk);
    w.direct = false;
    w.attic_on();
    w.on(0);
    w.run(5);
    w.say(1, "Kim?");
    w.run(5);
    assert!(w.texts(0).contains(&text("Kim?")));
}

/// How much is sent to a device that fetches a long history?
#[test]
fn history_is_sent_again() {
    let (mut w, words) = trio();
    let id = w.talk(1).id;
    for n in 0..6000 {
        w.tell(n % 2, Command::Send { conversation: id, text: format!("message number {n}") });
    }
    let history: usize =
        w.attic_disk.iter().filter(|(k, _)| k.starts_with(b"e/")).map(|(_, v)| v.len()).sum();
    w.off(0);
    let new = add(&mut w, &words);
    let mut bytes = 0;
    loop {
        w.connect();
        w.collect();
        if let Some((from, to, m)) = w.wire.front()
            && *from == ATTIC
            && *to == new
        {
            bytes += size(m);
        }
        if !w.step() {
            break;
        }
    }
    assert_eq!(w.texts(new).len(), 6000);
    assert!(bytes < history * 3 / 2);
}

/// A stranger who knows only the attic's key.
#[test]
fn stranger_fills_the_attic() {
    let mut w = friends();
    w.direct = true;
    let eve = w.add_client();
    let device = w.clients[eve].core.device_key().device();
    w.tell(eve, Command::OpenLink(attic_link(&w)));
    w.attic.take_effects();
    for n in 0..10_001u32 {
        let mut address = [0; 32];
        address[..4].copy_from_slice(&n.to_be_bytes());
        // one small blob; 64 of 16 KiB are allowed
        let blobs = if n == 0 { 65 } else { 1 };
        for b in 0..blobs {
            let blob = if n == 0 { vec![b as u8; 16 * 1024] } else { vec![1] };
            w.attic.message(
                device,
                Message::MailboxAppend { address: MailboxAddress(address), blob },
                w.now,
            );
            w.attic.take_effects();
        }
    }
    // Others can still invite.
    let pat = w.add_client();
    w.create(pat, "Pat");
    w.tell(0, Command::Invite);
    let link = w
        .see(0)
        .invites
        .iter()
        .find_map(|v| match &v.state {
            InviteState::Link(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    w.tell(pat, Command::OpenLink(link));
    w.run(12);
    assert!(matches!(w.see(0).invites[0].state, InviteState::Compare { .. }));
}

/// A false link gives its attic everything (sealed) and the push address.
#[test]
fn a_link_makes_its_attic_trusted() {
    let mut w = friends();
    w.say(0, "private");
    w.tell(0, push());
    let bad = loft_attic::Attic::load(vec![]);
    let key = bad.connection_secret().public();
    let link = loft_people_link(key.0);
    w.tell(0, Command::OpenLink(link));
    let peer = loft_net::Peer { device: bad.device_key().device(), connection_key: key };
    w.clients[0].core.connected(peer, w.now);
    let own = kim(&w);
    let room = RoomId(w.talk(0).id.0);
    let mut out = w.clients[0].core.take_effects().sends;
    w.clients[0].core.message(
        peer.device,
        Message::Have {
            rooms: vec![(room, Default::default()), (RoomId::own(own), Default::default())],
        },
        w.now,
    );
    out.extend(w.clients[0].core.take_effects().sends);
    let entries: usize = out
        .iter()
        .filter(|(d, _)| *d == peer.device)
        .map(|(_, m)| if let Message::Entries { entries, .. } = m { entries.len() } else { 0 })
        .sum();
    let push = out
        .iter()
        .any(|(d, m)| *d == peer.device && matches!(m, Message::PushSubscription(Some(_))));
    assert_eq!((entries, push), (0, false));
}
fn loft_people_link(attic: [u8; 32]) -> String {
    // from, attic, secret
    let bytes = [[7u8; 32], attic, [9; 32]].concat();
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::from("https://loft.example/#i=");
    for c in bytes.chunks(3) {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        for i in 0..=c.len() {
            out.push(char::from(A[(n >> (18 - 6 * i)) as usize & 63]));
        }
    }
    out
}

/// Disk writes while one invite is open and nothing happens.
#[test]
fn idle_writes() {
    let mut w = friends();
    w.tell(0, Command::Invite);
    w.run(5);
    let mut writes = 0;
    for _ in 0..600 {
        w.now += 1000;
        let now = w.now;
        w.clients[0].core.tick(now);
        w.clients[0].core.snapshot();
        loop {
            let out = w.clients[0].core.take_effects();
            if !out.puts.is_empty() {
                writes += 1;
            }
            if out.sends.is_empty() {
                break;
            }
            for (_, m) in out.sends {
                let me = w.clients[0].core.device_key().device();
                w.attic.message(me, m, now);
                let from = w.attic.device_key().device();
                for (_, m) in w.attic.take_effects().sends {
                    w.clients[0].core.message(from, m, now);
                }
            }
        }
    }
    assert!(writes < 5);
}

/// The clock was wrong (ahead) and is corrected.
#[test]
fn clock_goes_back() {
    let mut w = friends();
    w.direct = true;
    w.now += 30 * 24 * 3600 * 1000;
    w.run(5);
    w.now -= 30 * 24 * 3600 * 1000;
    let pat = w.add_client();
    w.create(pat, "Pat");
    w.tell(0, Command::Invite);
    let link = w
        .see(0)
        .invites
        .iter()
        .find_map(|v| match &v.state {
            InviteState::Link(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    w.tell(pat, Command::OpenLink(link));
    w.run(30);
    assert!(matches!(w.see(0).invites[0].state, InviteState::Compare { .. }));
}

/// The attic comes back from an old copy, and is then replaced by a new one.
#[test]
fn old_attic_copy() {
    let (mut w, words) = trio();
    w.say(0, "one");
    let old = w.attic_disk.clone();
    let desk = add(&mut w, &words);
    w.run(10);
    w.say(1, "two");
    w.say(desk, "three");
    w.attic_off();
    w.attic_disk = old;
    w.off(0);
    w.attic_on();
    w.run(5);
    w.say(1, "four");
    w.say(desk, "five");
    w.on(0);
    w.run(5);
    for i in 0..3 {
        assert_eq!(w.texts(i).len(), 5);
    }
    let new = add(&mut w, &words);
    w.run(20);
    assert_eq!(w.texts(new).len(), 5);
    w.say(new, "six");
    for i in 0..4 {
        assert_eq!(w.texts(i).len(), 6, "{i}");
    }
}

/// Both devices read the same list; one of them goes to sleep before it says so.
#[test]
fn second_new_device_cannot_write() {
    let (mut w, words) = trio();
    w.say(0, "old");
    let b = add(&mut w, &words);
    let c = add(&mut w, &words);
    while !(w.clients[b].disk.contains_key(b"me".as_slice())
        && w.clients[c].disk.contains_key(b"me".as_slice()))
    {
        assert!(w.step());
    }
    w.off(c);
    w.run(10);
    w.on(c);
    w.run(20);
    for i in 0..4 {
        w.on(i);
    }
    w.run(20);
    w.say(c, "typed on the new device");
    assert!(w.texts(c).contains(&text("typed on the new device")));
}

/// A backlog and a message of my own at the same time.
#[test]
fn backlog_and_writing() {
    let (mut w, _) = trio();
    let id = w.talk(1).id;
    w.off(1);
    for n in 0..3000 {
        let now = w.now;
        w.clients[0]
            .core
            .command(Command::Send { conversation: id, text: format!("message number {n}") }, now);
        if n % 500 == 0 {
            w.settle();
        }
    }
    w.settle();
    w.on(1);
    let backlog = 3000 * 300;
    // The first Have went out and was answered; the person types five short messages before the backlog is there.
    let mut bytes = 0;
    let mut typed = 0;
    for turn in 0.. {
        w.connect();
        w.collect();
        if turn > 6 && typed < 5 && turn % 2 == 0 {
            typed += 1;
            let now = w.now;
            w.clients[1]
                .core
                .command(Command::Send { conversation: id, text: format!("mine {typed}") }, now);
        }
        if let Some((from, to, m)) = w.wire.front()
            && *from == ATTIC
            && *to == 1
        {
            bytes += size(m);
        }
        if !w.step() {
            break;
        }
    }
    assert_eq!(w.texts(0), w.texts(1));
    assert!(bytes < backlog * 2);
}

#[test]
fn seq_at_the_end() {
    let mut w = friends();
    let room = RoomId(w.talk(0).id.0);
    let sam = w.clients[1].core.device_key();
    let attic = w.attic.device_key().device();
    // A bad attic with any key pair of its own is enough.
    let mut have = loft_client_have();
    have.0.insert(sam.device(), u64::MAX);
    let now = w.now;
    w.clients[0].core.message(attic, Message::Have { rooms: vec![(room, have)] }, now);
    let entry = loft_data::Header {
        room,
        device: sam.device(),
        seq: u64::MAX,
        previous: Some(loft_data::RecordHash([1; 32])),
        after: vec![],
        clock: 0,
        at_ms: 0,
        body: loft_data::Body { kind: 9, data: vec![] },
    }
    .sign(&sam)
    .unwrap();
    w.clients[0].core.message(
        attic,
        Message::Entries { room, entries: vec![entry.signed().clone()] },
        now,
    );
}
fn loft_client_have() -> loft_log::Have {
    Default::default()
}

/// A bad attic fills the memory of a client with entries of nobody.
#[test]
fn waiting_entries_of_strangers() {
    let mut w = friends();
    let room = RoomId(w.talk(0).id.0);
    let attic = w.attic.device_key().device();
    let eve = loft_data::SecretKey::from_seed([66; 32]);
    let now = w.now;
    for n in 0..5001u64 {
        let e = loft_data::Header {
            room,
            device: eve.device(),
            seq: 1,
            previous: Some(loft_data::RecordHash([1; 32])),
            after: vec![],
            clock: n,
            at_ms: 0,
            body: loft_data::Body { kind: 9, data: vec![] },
        }
        .sign(&eve)
        .unwrap();
        w.clients[0].core.message(
            attic,
            Message::Entries { room, entries: vec![e.signed().clone()] },
            now,
        );
        w.clients[0].core.take_effects();
    }
    // Now an honest reordering (two peers) is refused as Full. Memory: 5000 * 256 KiB = 1.3 GB.
    w.say(1, "hi");
}

/// The chat was opened with a link on a new device that then joined an existing person.
#[test]
fn invite_link_then_words() {
    let mut w = World::new(2);
    w.direct = true;
    w.create(0, "Kim");
    w.claim(0);
    let words = w.create(1, "Sam");
    w.tell(0, Command::Invite);
    let InviteState::Link(link) = w.see(0).invites[0].state.clone() else { panic!() };
    let d = w.add_client();
    w.tell(d, Command::OpenLink(link));
    let link = Some(w.see(1).device_link);
    w.tell(d, Command::AddThisDevice { words, attic_link: link, device_label: "desk".into() });
    w.run(20);
    assert_eq!(w.see(d).invites.len(), 1);
}

/// A new attic gets the history from the owner. The attic sends it back.
#[test]
fn upload_is_echoed() {
    let (mut w, _) = trio();
    let id = w.talk(0).id;
    w.attic_off();
    w.off(1);
    for n in 0..10_000 {
        let now = w.now;
        w.clients[0]
            .core
            .command(Command::Send { conversation: id, text: format!("message number {n}") }, now);
    }
    w.attic_on();
    let mut down = 0;
    loop {
        w.connect();
        w.collect();
        if let Some((from, to, m)) = w.wire.front()
            && *from == ATTIC
            && *to == 0
        {
            down += size(m);
        }
        if !w.step() {
            break;
        }
    }
    let mut echoed = 0;
    // ten short messages, typed within one round trip
    for n in 0..10 {
        let now = w.now;
        w.clients[0]
            .core
            .command(Command::Send { conversation: id, text: format!("burst {n}") }, now);
    }
    loop {
        w.connect();
        w.collect();
        if let Some((from, to, Message::Entries { entries, .. })) = w.wire.front()
            && *from == ATTIC
            && *to == 0
        {
            echoed += entries.len();
        }
        if !w.step() {
            break;
        }
    }
    assert_eq!((down, echoed), (0, 0));
}

/// Two devices each; all crash, restart, write, delete, go off, at any moment.
#[test]
fn chaos_with_four() {
    let seeds = std::env::var("LOFT_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(20u64);
    let mut bad = 0;
    for seed in 1..=seeds {
        let mut w = World::new(2);
        let kims = w.create(0, "Kim");
        w.claim(0);
        let sams = w.create(1, "Sam");
        w.meet(0, 1);
        w.direct = seed % 3 != 0;
        let mut state = seed * 7919;
        let mut random = move |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        let mut said = 0;
        for turn in 0..260 {
            if turn == 40 || turn == 90 {
                w.attic_on();
                for i in 0..w.clients.len() {
                    w.on(i);
                }
                w.run(6);
                add(&mut w, if turn == 40 { &kims } else { &sams });
                for _ in 0..random(30) {
                    w.step();
                }
            }
            if turn == 70 || turn == 120 {
                w.attic_on();
                w.run(15);
            }
            let i = random(w.clients.len() as u64) as usize;
            match random(13) {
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
                        let before = w.talk(i).messages.len();
                        w.tell_only(
                            i,
                            Command::Send { conversation, text: format!("s{seed}-{turn}") },
                        );
                        if w.talk(i).messages.len() > before {
                            said += 1;
                        }
                        let m = w.talk(i).messages.iter().rfind(|m| m.mine).map(|m| m.id);
                        if let (true, Some(message)) = (random(8) == 0, m) {
                            w.tell_only(i, Command::Delete { conversation, message });
                        }
                        if random(4) == 0 {
                            w.tell_only(i, Command::MarkRead(conversation));
                        }
                    }
                }
            }
        }
        w.attic_on();
        for i in 0..w.clients.len() {
            w.on(i);
        }
        w.run(30);
        let ready: Vec<_> =
            (0..w.clients.len()).filter(|i| w.see(*i).stage == Stage::Ready).collect();
        let first = w.texts(0);
        let ok = first.len() == said
            && ready.iter().all(|i| {
                w.texts(*i) == first
                    && w.talk(*i)
                        .messages
                        .iter()
                        .all(|m| !m.mine || m.delivery == Some(Delivery::Delivered))
            });
        if !ok {
            bad += 1;
            println!(
                "seed {seed}: said {said} ready {ready:?} {:?}",
                ready
                    .iter()
                    .map(|i| (
                        w.texts(*i).len(),
                        w.talk(*i).messages.iter().filter(|m| m.content == Content::Locked).count(),
                        w.talk(*i)
                            .messages
                            .iter()
                            .filter(|m| m.mine && m.delivery != Some(Delivery::Delivered))
                            .count()
                    ))
                    .collect::<Vec<_>>()
            );
        }
    }
    assert_eq!(bad, 0);
}

/// Sam adds a desktop after opening the link and before Kim's yes; the phone then stays off.
#[test]
fn device_added_during_an_invite() {
    let mut w = World::new(2);
    w.create(0, "Kim");
    w.claim(0);
    let sams = w.create(1, "Sam");
    let pat = w.add_client();
    w.create(pat, "Pat");
    w.meet(0, 1); // Sam is a friend, so the attic has the own room
    w.tell(0, Command::Invite);
    let link = w
        .see(0)
        .invites
        .iter()
        .find_map(|v| match &v.state {
            InviteState::Link(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    w.tell(1, Command::OpenLink(link));
    let desk = add(&mut w, &sams);
    w.run(15);
    let invite = w.see(0).invites.last().cloned().unwrap();
    w.tell(0, Command::WordsMatch { invite: invite.id, matches: true });
    w.run(6);
    w.off(1); // lost right after
    let conversation = w_last(&mut w, 0);
    w.tell(0, Command::Send { conversation, text: "in the new conversation".into() });
    w.run(10);
    let seen = w.see(desk).conversations;
    let last = seen.iter().find(|c| c.id == conversation).and_then(|c| c.messages.last());
    assert_eq!(last.map(|m| &m.content), Some(&Content::Text("in the new conversation".into())));
}
fn w_last(w: &mut World, i: usize) -> loft_client::ConversationId {
    w.see(i)
        .conversations
        .iter()
        .find(|c| c.messages.is_empty())
        .map(|c| c.id)
        .unwrap_or_else(|| w.see(i).conversations[0].id)
}

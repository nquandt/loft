use loft_client::{Command, Delivery, File, FileOut, FileState, SendingId};
use loft_data::{CHUNK, FileId};
use loft_net::{Message, Missing, Route};

use crate::world::{ATTIC, World};
use crate::{friends, text};

/// Bytes that look like no known photo.
fn some(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i * 7 % 253) as u8).collect()
}

/// Kim and Sam, connected to each other through a relay, with no attic.
fn alone() -> World {
    let mut w = friends();
    w.attic_off();
    w.direct = true;
    w.settle();
    w
}

fn only(w: &mut World, i: usize) -> File {
    let files = w.files(i);
    assert_eq!(files.len(), 1, "client {i}");
    (*files[0].1).clone()
}

#[test]
fn a_photo_comes_by_itself_and_another_file_on_a_tap() {
    let mut w = alone();
    let (photo, pdf) = (some(300_000), some(CHUNK * 3));
    w.say(0, "look");
    w.attach(0, "beach.jpg", true, &photo);
    w.settle();
    let (id, file) = w.files(1)[0].clone();
    assert_eq!((file.name.as_str(), file.state, file.out), ("beach.jpg", FileState::Here, None));
    let picture = file.picture.as_ref().unwrap();
    assert_eq!((picture.width, picture.height, &picture.preview[..]), (40, 30, &[1, 2][..]));
    assert!(w.bytes(1, id).unwrap() == photo);
    assert_eq!(only(&mut w, 0).out, None, "Kim knows that Sam has it");
    assert_eq!(w.texts(1)[0], text("look"));

    w.attach(1, "../bill.pdf", false, &pdf);
    w.settle();
    let (id, file) = w.files(0)[1].clone();
    assert_eq!((file.name.as_str(), file.state), ("bill.pdf", FileState::Offered));
    assert!(w.bytes(0, id).is_none());
    w.get(0, id);
    assert!(w.bytes(0, id).unwrap() == pdf);
    assert_eq!(w.files(0)[1].1.state, FileState::Here);
    // Both have all after a restart.
    for i in [0, 1] {
        w.on(i);
        w.settle();
        assert!(w.files(i).iter().all(|(_, file)| file.state == FileState::Here));
    }
}

#[test]
fn a_file_waits_for_the_other_person_and_goes_on_after_every_break() {
    let mut w = alone();
    w.off(1);
    let film = some(CHUNK * 12 + 5);
    w.attach(0, "film.mp4", true, &film);
    w.run(1);
    assert_eq!(only(&mut w, 0).out, Some(FileOut::WhenBothHere));
    assert_eq!(w.talk(0).messages[0].delivery, Some(Delivery::Waiting));
    w.on(1);
    let mut most = 0;
    for break_ in 0..40 {
        for _ in 0..12 {
            w.step();
        }
        if let FileState::Getting(percent) =
            w.files(1).first().map_or(FileState::Offered, |f| f.1.state)
        {
            most = most.max(percent);
        }
        w.on(break_ % 2);
    }
    w.run(40);
    let (id, _) = w.files(1)[0];
    assert!(w.bytes(1, id).unwrap() == film);
    assert!(most > 50, "it never got further than {most} %");
    let chunks = w.clients[1].files.len();
    assert_eq!(chunks, 13);
}

#[test]
fn large_files_never_use_a_relay() {
    let mut w = alone();
    let film = some(5 * 1024 * 1024 + 1);
    w.attach(0, "film.mp4", false, &film);
    w.settle();
    let (id, _) = w.files(1)[0];
    w.get(1, id);
    w.run(2);
    assert_eq!(only(&mut w, 1).state, FileState::NeedsDirect);
    assert_eq!(only(&mut w, 0).out, Some(FileOut::NeedsDirect));
    assert!(w.clients[1].files.is_empty());

    // A receiver that asks all the same gets nothing.
    let talk = w.talk(0).id;
    let file = w.clients[0].core.whole_file(talk, id.0).unwrap().id();
    let sam = w.peer(1).device;
    let room = loft_data::RoomId(w.talk(0).id.0);
    w.clients[0].core.message(sam, Message::FileWant { room, file, chunk: 0 }, w.now);
    let out = w.clients[0].core.take_effects();
    let no = |m: &Message| matches!(m, Message::FileMissing { why: Missing::TooLargeForRelay, .. });
    assert!(out.file_sends.is_empty() && out.sends.iter().any(|(to, m)| *to == sam && no(m)));

    w.set_route(Route::Direct);
    while !matches!(w.files(1)[0].1.state, FileState::Getting(20..)) {
        w.now += 100;
        w.clients[1].core.tick(w.now);
        w.step();
    }
    let FileState::Getting(percent) = only(&mut w, 1).state else { panic!("it does not start") };
    assert!(matches!(only(&mut w, 0).out, Some(FileOut::Going(_))));
    // The path turns into a relay in the middle. What is on its way then is not taken either.
    w.set_route(Route::Relay);
    w.collect();
    let before = w.clients[1].files.len();
    w.run(35);
    assert_eq!(only(&mut w, 1).state, FileState::NeedsDirect);
    assert_eq!(w.clients[1].files.len(), before);
    assert!(percent < 100);
    w.set_route(Route::Direct);
    w.run(35);
    assert!(w.bytes(1, id).unwrap() == film);
}

#[test]
fn stop_and_get_again() {
    let mut w = alone();
    w.attach(0, "a.jpg", true, &some(CHUNK * 8));
    while !matches!(w.files(1).first().map(|f| f.1.state), Some(FileState::Getting(1..))) {
        assert!(w.step());
    }
    let (message, _) = w.files(1)[0];
    let conversation = w.talk(1).id;
    w.tell(1, Command::StopFile { conversation, message });
    w.run(40);
    assert_eq!(only(&mut w, 1).state, FileState::Offered);
    assert!(w.clients[1].files.is_empty());
    w.on(1);
    w.run(2);
    assert_eq!(only(&mut w, 1).state, FileState::Offered, "it does not start again by itself");
    w.get(1, message);
    assert_eq!(only(&mut w, 1).state, FileState::Here);
}

#[test]
fn a_file_that_is_being_read_can_be_cancelled_and_leaves_nothing() {
    let mut w = alone();
    let bytes = some(CHUNK * 9);
    w.choose(0, 5, "one.pdf", false, bytes.len());
    w.choose(0, 6, "two.pdf", false, 3);
    let mut rest = &bytes[..];
    for _ in 0..5 {
        w.read_on(0, &mut rest);
    }
    let sending = w.talk(0).sending.clone();
    assert!(sending.len() == 2 && sending[0].percent > 0 && !w.clients[0].files.is_empty());
    w.tell(0, Command::CancelSending(SendingId(5)));
    assert_eq!(w.talk(0).sending.len(), 1);
    let mut two = &b"abc"[..];
    while w.read_on(0, &mut two) {}
    w.settle();
    assert_eq!((only(&mut w, 1).name.as_str(), w.clients[0].files.len()), ("two.pdf", 1));

    // The program ends in the middle.
    w.choose(0, 7, "three.pdf", false, bytes.len());
    let mut rest = &bytes[..];
    for _ in 0..5 {
        w.read_on(0, &mut rest);
    }
    assert!(w.clients[0].files.len() > 1);
    w.on(0);
    w.settle();
    assert_eq!((w.files(0).len(), w.clients[0].files.len()), (1, 1));

    // It cannot be read to its end.
    w.choose(0, 8, "four.pdf", false, 10);
    while w.read_on(0, &mut &b""[..]) {}
    assert!(w.see(0).problem.unwrap().starts_with("four.pdf could not be read"));
    assert_eq!(w.files(0).len(), 1);
}

#[test]
fn deleting_removes_the_bytes_everywhere() {
    let mut w = alone();
    w.attach(0, "a.jpg", true, &some(CHUNK * 2));
    w.settle();
    assert_eq!((w.clients[0].files.len(), w.clients[1].files.len()), (2, 2));
    w.off(1);
    let (message, _) = w.files(0)[0];
    let conversation = w.talk(0).id;
    w.tell(0, Command::Delete { conversation, message });
    assert!(w.clients[0].files.is_empty() && w.files(0).is_empty());
    w.on(1);
    w.settle();
    assert!(w.clients[1].files.is_empty() && w.files(1).is_empty());
    assert!(!w.clients[0].disk.keys().any(|key| key.starts_with(b"f/")));
    w.on(1);
    w.settle();
    assert!(w.clients[1].files.is_empty());
}

#[test]
fn a_full_disk_is_said_and_can_be_tried_again() {
    let mut w = alone();
    let big = some(CHUNK * 6);
    w.attach(0, "a.jpg", true, &big);
    while w.clients[1].files.is_empty() {
        assert!(w.step());
    }
    let key = w.clients[1].files.pop_first().unwrap().0;
    w.clients[1].core.files_not_stored(&[key], true);
    w.run(30);
    assert_eq!(only(&mut w, 1).state, FileState::NoSpace);
    let (message, _) = w.files(1)[0];
    w.get(1, message);
    assert!(w.bytes(1, message).unwrap() == big);

    w.choose(0, 9, "b.pdf", false, big.len());
    let mut rest = &big[..];
    while w.clients[0].files.len() == 6 {
        w.read_on(0, &mut rest);
    }
    let key = w.clients[0].files.keys().find(|k| !w.clients[1].files.contains_key(*k)).cloned();
    let key = key.unwrap();
    w.clients[0].files.remove(&key);
    w.clients[0].core.files_not_stored(&[key], true);
    w.settle();
    assert!(w.see(0).problem.unwrap().contains("no space left"));
    assert_eq!((w.files(0).len(), w.clients[0].files.len()), (1, 6));
}

/// Sam's second device was added later. It gets a file from Sam's first one while Kim is away.
#[test]
fn any_device_that_has_a_file_can_give_it() {
    let mut w = World::new(2);
    let (_, words) = (w.create(0, "Kim"), w.create(1, "Sam"));
    w.claim(0);
    w.meet(0, 1);
    w.direct = true;
    let photo = some(CHUNK * 3);
    w.attach(0, "a.jpg", true, &photo);
    w.settle();
    let desk = w.add_client();
    let attic_link = Some(crate::attic_link(&w));
    let device_label = "desk".into();
    w.tell(desk, Command::AddThisDevice { words, attic_link, device_label });
    w.run(8);
    w.off(0);
    w.on(desk);
    w.run(25);
    let (id, _) = w.files(desk)[0];
    assert!(w.bytes(desk, id).unwrap() == photo);
}

#[test]
fn wrong_chunks_and_strangers_change_nothing() {
    let mut w = alone();
    w.attach(0, "a.pdf", false, &some(CHUNK * 2));
    w.settle();
    let (message, _) = w.files(1)[0];
    let room = loft_data::RoomId(w.talk(0).id.0);
    let talk = w.talk(0).id;
    let file = w.clients[0].core.whole_file(talk, message.0).unwrap().id();
    let stranger = w.add_client();
    w.create(stranger, "Eve");
    w.join(0, stranger);
    let (kim, eve) = (w.peer(0).device, w.peer(stranger).device);
    for message in [
        Message::FileWant { room, file, chunk: 0 },
        Message::FileHave { room, files: vec![file] },
        Message::FileOffer { room, files: vec![(file, 5)] },
        Message::FileForget { room, files: vec![file] },
    ] {
        w.clients[0].core.message(eve, message, w.now);
    }
    let out = w.clients[0].core.take_effects();
    assert!(out.file_sends.is_empty() && out.file_deletes.is_empty() && out.sends.is_empty());

    // Nobody asked for these.
    for chunk in [0, 1, 9, u32::MAX] {
        for file in [file, FileId([9; 32])] {
            let data = vec![0; 10];
            w.clients[1].core.message(kim, Message::FileChunk { file, chunk, data }, w.now);
        }
    }
    w.settle();
    assert!(w.clients[1].files.is_empty());
    // And this one is asked for, but it is not what the message promised.
    let conversation = w.talk(1).id;
    w.tell_only(1, Command::GetFile { conversation, message });
    w.clients[1].core.message(kim, Message::FileChunk { file, chunk: 0, data: vec![0; 10] }, w.now);
    w.run(40);
    assert!(w.bytes(1, message).is_none());
    assert_eq!(only(&mut w, 1).state, FileState::Waiting, "Kim is not asked any more");
}

#[test]
fn a_file_that_the_sender_lost_is_gone() {
    let mut w = alone();
    w.attach(0, "a.pdf", false, &some(10));
    w.settle();
    w.clients[0].files.clear();
    w.on(0);
    let (message, _) = w.files(1)[0];
    w.get(1, message);
    assert_eq!(only(&mut w, 1).state, FileState::Gone);
}

#[test]
fn the_attic_keeps_small_files_for_someone_who_is_away() {
    let mut w = friends();
    let photo = some(CHUNK * 5 + 9);
    w.off(1);
    w.attach(0, "a.jpg", true, &photo);
    w.attach(0, "film.mp4", false, &some(5 * 1024 * 1024 + 1));
    w.run(3);
    assert_eq!(w.files(0)[0].1.out, None, "the attic has it");
    assert_eq!(w.files(0)[1].1.out, Some(FileOut::WhenBothHere));
    assert_eq!(w.attic_files.len(), 6);
    w.off(0);
    w.on(1);
    w.run(3);
    let files = w.files(1);
    assert!(w.bytes(1, files[0].0).unwrap() == photo);
    w.get(1, files[1].0);
    w.run(3);
    assert_eq!(w.files(1)[1].1.state, FileState::Waiting);
    // Nothing that is readable is there.
    let part = &photo[..64];
    assert!(!w.attic_files.values().any(|c| c.windows(64).any(|w| w == part)));

    // Kim deletes it while the attic is away.
    w.off(1);
    w.attic_off();
    w.on(0);
    let (conversation, message) = (w.talk(0).id, files[0].0);
    w.tell(0, Command::Delete { conversation, message });
    assert_eq!(w.attic_files.len(), 6);
    w.on(0);
    w.attic_on();
    w.run(2);
    assert!(w.attic_files.is_empty());
    assert!(!w.attic_disk.keys().any(|key| key.starts_with(b"f/")));
    assert_eq!(w.clients[0].disk.keys().filter(|key| key.starts_with(b"f/")).count(), 0);
}

#[test]
fn the_attic_stays_within_its_limit_and_takes_nothing_from_strangers() {
    let mut w = friends();
    w.attic_limit = CHUNK as u64 * 3;
    w.attic_on();
    w.off(1);
    for (at, name) in ["1", "2", "3"].iter().enumerate() {
        w.now += 1000;
        w.attach(0, name, true, &some(CHUNK * 2 + at));
        w.run(2);
    }
    assert_eq!(w.attic_files.len(), 3, "only the newest one fits");
    w.off(0);
    w.on(1);
    w.run(3);
    let states: Vec<_> = w.files(1).iter().map(|(_, file)| file.state).collect();
    assert_eq!(states, [FileState::Waiting, FileState::Waiting, FileState::Here]);

    let stranger = w.add_client();
    w.create(stranger, "Eve");
    w.join(stranger, ATTIC);
    let eve = w.peer(stranger).device;
    let (room, file) = (loft_data::RoomId(w.talk(1).id.0), FileId([7; 32]));
    let kept = FileId(w.attic_files.keys().next().unwrap()[..32].try_into().unwrap());
    for message in [
        Message::FileOffer { room, files: vec![(file, 10)] },
        Message::FileChunk { file, chunk: 0, data: vec![0; 26] },
        Message::FileWant { room, file: kept, chunk: 0 },
        Message::FileForget { room, files: vec![kept] },
    ] {
        w.attic.message(eve, message, w.now);
    }
    let out = w.attic.take_effects();
    assert!(out.sends.is_empty() && out.file_sends.is_empty());
    assert!(out.file_puts.is_empty() && out.file_deletes.is_empty() && out.puts.is_empty());

    // A friend cannot delete or replace what the other one sent, or send more than promised.
    let sam = w.peer(1).device;
    w.attic.message(sam, Message::FileForget { room, files: vec![kept] }, w.now);
    w.attic.message(sam, Message::FileOffer { room, files: vec![(file, u64::MAX)] }, w.now);
    w.attic.message(sam, Message::FileOffer { room, files: vec![(file, 10)] }, w.now);
    w.attic.message(sam, Message::FileChunk { file, chunk: 0, data: vec![0; 999] }, w.now);
    let out = w.attic.take_effects();
    assert!(out.file_puts.is_empty() && out.file_deletes.is_empty());
}

/// Files, deletions, breaks and changing paths in every order. In the end all are where they
/// should be, and no byte is left of what was deleted.
#[test]
fn chaos_with_files() {
    let seeds = std::env::var("LOFT_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(6u64);
    for seed in 1..=seeds {
        let mut w = friends();
        w.direct = true;
        let mut state = seed;
        let mut random = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        for turn in 0..100 {
            let i = random(2) as usize;
            match random(14) {
                0 => w.off(i),
                1 | 2 => w.on(i),
                3 => w.attic_off(),
                4 => w.attic_on(),
                5 => w.run(random(4)),
                6 => w.set_route(if random(2) == 0 { Route::Relay } else { Route::Direct }),
                7..10 => {
                    for _ in 0..random(20) {
                        w.step();
                    }
                }
                10 if w.clients[i].on => {
                    let mine =
                        w.talk(i).messages.iter().filter(|m| m.mine).map(|m| m.id).next_back();
                    if let Some(message) = mine {
                        let conversation = w.talk(i).id;
                        w.tell_only(i, Command::Delete { conversation, message });
                    }
                }
                11 if w.clients[i].on => {
                    if let Some((message, _)) = w.files(i).last() {
                        let (conversation, message) = (w.talk(i).id, *message);
                        w.tell_only(i, Command::StopFile { conversation, message });
                    }
                }
                _ if w.clients[i].on => {
                    let size = random(6) as usize * CHUNK + turn;
                    w.attach(i, &format!("{turn}"), random(3) > 0, &some(size));
                }
                _ => {}
            }
        }
        w.set_route(Route::Direct);
        w.attic_on();
        w.on(0);
        w.on(1);
        w.run(5);
        for i in [0, 1] {
            for (message, _) in w.files(i) {
                w.get(i, message);
            }
        }
        w.run(60);
        let ids: Vec<_> = w.files(0).into_iter().map(|(id, _)| id).collect();
        let mut chunks = 0;
        for id in &ids {
            let bytes = w.bytes(0, *id).unwrap_or_else(|| panic!("seed {seed}: missing"));
            assert!(w.bytes(1, *id) == Some(bytes.clone()), "seed {seed}");
            assert!(bytes == some(bytes.len()), "seed {seed}");
            chunks += bytes.len().div_ceil(CHUNK);
        }
        for i in [0, 1] {
            assert_eq!(w.files(i).len(), ids.len(), "seed {seed}");
            assert_eq!(w.clients[i].files.len(), chunks, "seed {seed}, client {i}");
            assert_eq!(w.attic_files.len(), chunks, "seed {seed}, attic");
            assert!(w.files(i).iter().all(|(_, f)| f.out.is_none()), "seed {seed}, client {i}");
        }
    }
}

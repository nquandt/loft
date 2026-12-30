//! The 24 words shut out a device that was lost or stolen. The lost one here is as bad as can be: it
//! never erases itself, and goes on with everything it knew.

use loft_client::{Command, Content, Stage};

use crate::adding::{join, pair_with_words};
use crate::text;
use crate::world::{ATTIC, World};

fn remove(w: &mut World, by: usize, gone: &[usize], words: &str) {
    let devices = gone.iter().map(|i| w.peer(*i).device.0).collect();
    w.tell(by, Command::RemoveDevices { devices, words: words.into() });
}

fn count(w: &mut World, i: usize) -> usize {
    w.see(i).devices.len()
}

#[test]
fn a_removed_device_gets_nothing_and_says_nothing() {
    for (attic, online) in [(false, true), (false, false), (true, true), (true, false)] {
        let (mut w, words) = pair_with_words(attic);
        w.say(1, "before");
        let lost = w.add_client();
        join(&mut w, 0, lost, false);
        assert_eq!(w.texts(lost), [text("before")]);
        if !online {
            w.off(lost);
        }
        remove(&mut w, 0, &[lost], &words);
        assert_eq!((w.see(0).problem, count(&mut w, 0)), (None, 1));
        w.run(3);
        w.say(0, "secret");
        w.say(1, "also secret");
        w.on(lost);
        w.run(10);
        assert_eq!(w.texts(lost), [text("before")], "attic {attic}, online {online}");
        assert!(w.clients[lost].core.is_removed(), "it hears that it must erase itself");

        // What it writes reaches nobody.
        w.say(lost, "from the thief");
        w.run(5);
        let all = [text("before"), text("secret"), text("also secret")];
        for i in [0, 1] {
            assert_eq!(w.texts(i), all, "client {i}");
        }
        // Not even after everyone started again.
        for i in [0, 1, lost] {
            w.on(i);
        }
        if attic {
            w.attic_on();
        }
        w.run(10);
        assert_eq!((w.texts(0), w.texts(1)), (all.to_vec(), all.to_vec()));
        assert_eq!(w.texts(lost).len(), 2, "attic {attic}, online {online}");
        w.sent = 0;
        w.run(10);
        assert!(w.sent < 80, "{} messages while nothing happens", w.sent);
    }
}

/// Even whoever gets hold of the entries cannot read them.
#[test]
fn new_messages_have_a_key_that_the_removed_device_lacks() {
    let (mut w, words) = pair_with_words(true);
    let lost = w.add_client();
    join(&mut w, 0, lost, false);
    w.off(lost);
    remove(&mut w, 0, &[lost], &words);
    w.say(0, "secret");
    w.say(1, "also secret");
    w.run(3);
    // Its disk with all entries of today, as if the attic had given them away.
    let entries: Vec<_> =
        w.clients[0].disk.iter().filter(|(key, _)| key.starts_with(b"e/")).collect();
    assert!(entries.len() > 5, "the prefix of entries changed");
    let entries: Vec<_> = entries.into_iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    w.clients[lost].disk.extend(entries);
    w.attic_off();
    w.set_direct(false);
    w.on(lost);
    let locked = format!("{:?}", Content::Locked);
    let seen = w.texts(lost);
    assert!(seen.iter().filter(|t| **t == locked).count() == 2, "{seen:?}");
}

#[test]
fn a_friend_who_was_away_shuts_it_out_as_soon_as_they_hear_of_it() {
    let (mut w, words) = pair_with_words(true);
    let lost = w.add_client();
    join(&mut w, 0, lost, false);
    w.off(1);
    remove(&mut w, 0, &[lost], &words);
    w.off(0);
    w.on(1);
    w.run(5);
    w.say(1, "only for Kim");
    w.run(3);
    assert!(!w.texts(lost).contains(&text("only for Kim")));
    w.on(0);
    w.run(5);
    assert!(w.texts(0).contains(&text("only for Kim")));
}

/// The phone let in the computer, and then the phone is stolen.
#[test]
fn what_the_lost_device_added_stays_or_goes_as_the_person_says() {
    for keep in [true, false] {
        let (mut w, words) = pair_with_words(false);
        let (desk, tablet) = (w.add_client(), w.add_client());
        join(&mut w, 0, desk, false);
        join(&mut w, 0, tablet, false);
        let phone = w.peer(0).device.0;
        let seen = w.see(desk).devices.into_iter().find(|d| d.id == phone).unwrap();
        assert_eq!(seen.added.len(), 2);
        let gone: &[usize] = if keep { &[0] } else { &[0, tablet] };
        remove(&mut w, desk, gone, &words);
        w.run(3);
        w.say(1, "news");
        w.run(3);
        assert!(w.texts(desk).contains(&text("news")));
        assert!(!w.texts(0).contains(&text("news")));
        assert_eq!(w.texts(tablet).contains(&text("news")), keep);
        assert_eq!(w.clients[tablet].core.is_removed(), !keep);
        assert_eq!(count(&mut w, desk), if keep { 2 } else { 1 });
        assert_eq!(w.see(desk).stage, Stage::Ready);
    }
}

/// While nobody looks, the thief lets a device of their own in.
#[test]
fn a_device_that_the_thief_added_goes_with_it() {
    let (mut w, words) = pair_with_words(true);
    let lost = w.add_client();
    join(&mut w, 0, lost, false);
    w.off(0);
    w.off(1);
    w.attic_off();
    let rogue = w.add_client();
    join(&mut w, lost, rogue, false);
    // Kim does not even know of it.
    w.off(lost);
    w.off(rogue);
    w.on(0);
    w.attic_on();
    remove(&mut w, 0, &[lost], &words);
    w.run(2);
    for i in [1, lost, rogue] {
        w.on(i);
    }
    w.run(5);
    w.say(1, "secret");
    w.run(5);
    assert!(!w.texts(lost).contains(&text("secret")));
    assert!(!w.texts(rogue).contains(&text("secret")));
    assert_eq!(count(&mut w, 0), 1);
}

#[test]
fn only_the_right_words_remove_and_never_this_device() {
    let (mut w, words) = pair_with_words(false);
    let other = w.add_client();
    join(&mut w, 0, other, false);
    let wrong = loft_people::Words::new([9; 32]).list().join(" ");
    for bad in ["", "hello", &wrong] {
        remove(&mut w, 0, &[other], bad);
        assert!(w.see(0).problem.is_some_and(|p| p.starts_with("These are not your")));
        assert_eq!(count(&mut w, 0), 2);
    }
    remove(&mut w, 0, &[0], &words);
    w.run(2);
    assert_eq!((count(&mut w, 0), count(&mut w, other)), (2, 2));
}

#[test]
fn the_attic_wakes_no_removed_phone() {
    let (mut w, words) = pair_with_words(true);
    let lost = w.add_client();
    join(&mut w, 0, lost, false);
    w.tell(
        lost,
        Command::EnablePush {
            endpoint: "https://push.example/x".into(),
            p256dh: vec![1],
            auth: vec![2],
            vapid_private: vec![3],
        },
    );
    w.off(lost);
    w.say(1, "ring");
    w.run(3);
    assert_eq!(w.pushes.len(), 1);
    remove(&mut w, 0, &[lost], &words);
    w.say(1, "quiet");
    w.run(8);
    assert_eq!(w.pushes.len(), 1);
    assert!(w.links.iter().any(|(_, b)| *b == ATTIC));
}

/// After it erased itself it is a new device, and can come back like one.
#[test]
fn it_can_be_added_again() {
    let (mut w, words) = pair_with_words(false);
    let other = w.add_client();
    join(&mut w, 0, other, false);
    remove(&mut w, 0, &[other], &words);
    w.run(2);
    assert!(w.clients[other].core.is_removed());
    w.off(other);
    let again = w.add_client();
    join(&mut w, 0, again, false);
    w.say(1, "hello again");
    w.run(2);
    assert!(w.texts(again).contains(&text("hello again")));
    assert_eq!(count(&mut w, 0), 2);
}

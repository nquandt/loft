//! One suite, run against every carrier. `limit_*` tests pass when the problem is present.
use std::collections::BTreeSet;

use seal_trial::Dice;
use seal_trial::carrier::Carrier;
use seal_trial::rules::*;

type Set = BTreeSet<DeviceId>;

struct World<C: Carrier> {
    rooms: Vec<Room<C>>,
    log: Vec<EntryOf<C>>,
}
fn give<C: Carrier>(r: &mut Room<C>, entries: &[EntryOf<C>]) {
    for e in entries {
        r.receive(e.clone());
    }
}
fn copy<C: Carrier>(r: &Room<C>) -> Room<C> {
    Room::load(&r.save()).unwrap()
}
fn has<C: Carrier>(r: &Room<C>, text: &str) -> bool {
    r.opened.values().any(|t| t == text.as_bytes())
}
fn sealed<C: Carrier>(log: &[EntryOf<C>]) -> usize {
    log.iter().filter(|e| matches!(e.body, Body::Sealed { .. })).count()
}

impl<C: Carrier> World<C> {
    /// `n` devices in one room, in step. The first `admins` are admins, most senior first.
    fn new(n: usize, admins: usize) -> Self {
        let (mut rooms, cards): (Vec<Room<C>>, Vec<_>) = (0..n).map(|_| Room::new_device()).unzip();
        let ids = cards.iter().map(|c| c.device).take(admins).skip(1).collect();
        let e = rooms[0].create(cards[1..].to_vec(), ids).unwrap();
        for r in &mut rooms[1..] {
            r.follow(e.room);
            r.receive(e.clone());
        }
        World { rooms, log: vec![e] }
    }
    fn id(&self, i: usize) -> DeviceId {
        self.rooms[i].me
    }
    fn ids(&self, who: &[usize]) -> Set {
        who.iter().map(|i| self.id(*i)).collect()
    }
    fn outsider(&mut self) -> CardOf<C> {
        let (mut r, card) = Room::new_device();
        r.follow(self.log[0].room);
        self.rooms.push(r);
        card
    }
    /// Everybody gets the whole log, in order.
    fn sync(&mut self) {
        for r in &mut self.rooms {
            give(r, &self.log);
        }
    }
    fn say(&mut self, i: usize, text: &str) {
        let sent = self.rooms[i].seal(text.as_bytes()).unwrap();
        self.log.extend(sent);
    }
    /// Everybody gets every entry in their own shuffled order with repeats, then repairs, until
    /// nobody has anything to add.
    fn settle(&mut self, dice: &mut Dice) {
        for round in 0.. {
            assert!(round < 20, "never settles");
            for r in &mut self.rooms {
                let mut mine = self.log.clone();
                mine.extend(self.log.iter().take(4).cloned());
                dice.shuffle(&mut mine);
                give(r, &mine);
                assert_eq!(r.pending_count(), 0);
            }
            let before = self.log.len();
            for r in &mut self.rooms {
                self.log.extend(r.repair().unwrap());
            }
            if self.log.len() == before {
                return;
            }
        }
    }
    fn agree(&self, on: &Set) {
        for r in &self.rooms {
            assert_eq!(&r.members(), on, "same members everywhere");
        }
    }
    fn no_failures(&self) {
        for r in &self.rooms {
            assert_eq!(r.failures, vec![]);
            assert_eq!(r.rejected.len(), 0);
        }
    }
}

// --- the original questions -------------------------------------------------------------

fn q1_group_with_a_second_device<C: Carrier>() {
    let mut w = World::<C>::new(4, 2); // Alice, Bob, Carol, Carol's other device
    for i in 0..4 {
        w.say(i, &format!("from {i}"));
        w.sync();
    }
    assert_eq!(w.log.len(), 5, "no extra key change was needed");
    assert!(w.rooms.iter().all(|r| r.opened.len() == 4));
    w.no_failures();
}

fn q2_newcomer_reads_history<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    w.say(0, "one");
    w.sync();
    let e = w.rooms[1].rotate().unwrap();
    w.log.push(e);
    w.say(1, "two");
    w.sync();
    let (card, _outsider) = (w.outsider(), w.outsider());
    let e = w.rooms[0].add(vec![card], false).unwrap();
    w.log.push(e);
    w.sync();
    assert!(has(&w.rooms[3], "one") && has(&w.rooms[3], "two"));
    assert_eq!(w.rooms[4].opened.len(), 0, "an outsider with the whole log reads nothing");
    w.no_failures();
}

fn q3_removed_member_is_locked_out<C: Carrier>() {
    let mut w = World::<C>::new(4, 1);
    w.say(0, "before");
    w.sync();
    let gone = vec![w.id(2), w.id(3)];
    let e = w.rooms[0].remove(gone).unwrap();
    w.log.push(e);
    w.say(0, "after");
    w.sync();
    w.say(1, "after too");
    w.sync();
    assert!(has(&w.rooms[1], "after") && has(&w.rooms[0], "after too"));
    for r in &w.rooms[2..] {
        assert!(has(r, "before") && !has(r, "after") && !has(r, "after too"));
    }
    w.agree(&w.ids(&[0, 1]));
}

type Act<C> = fn(&mut World<C>, usize, &[CardOf<C>]);

/// Devices 0 and 1 act apart; then 40 different delivery orders.
fn collide<C: Carrier>(first: Act<C>, second: Act<C>, expect: &[usize]) {
    for seed in 0..40 {
        let mut w = World::<C>::new(4, 2);
        let cards = [w.outsider(), w.outsider()];
        first(&mut w, 0, &cards);
        w.say(0, "early 0");
        second(&mut w, 1, &cards);
        w.say(1, "early 1");
        let mut dice = Dice(seed);
        w.settle(&mut dice);
        for i in expect {
            w.say(*i, "settled");
        }
        w.settle(&mut dice);
        w.agree(&w.ids(expect));
        w.no_failures();
        let all = sealed::<C>(&w.log);
        for (i, r) in w.rooms.iter().enumerate() {
            if expect.contains(&i) {
                assert_eq!(r.opened.len(), all, "{i} opened everything (seed {seed})");
            } else {
                assert!(!has(r, "settled"), "{i} is out (seed {seed})");
            }
        }
    }
}
fn act_add<C: Carrier>(w: &mut World<C>, by: usize, cards: &[CardOf<C>]) {
    let e = w.rooms[by].add(vec![cards[by].clone()], false).unwrap();
    w.log.push(e);
}
fn act_add_first<C: Carrier>(w: &mut World<C>, by: usize, cards: &[CardOf<C>]) {
    let e = w.rooms[by].add(vec![cards[0].clone()], false).unwrap();
    w.log.push(e);
}
fn act_remove<C: Carrier, const WHO: usize>(w: &mut World<C>, by: usize, _: &[CardOf<C>]) {
    let who = w.id(WHO);
    let e = w.rooms[by].remove(vec![who]).unwrap();
    w.log.push(e);
}

fn q4_add_add<C: Carrier>() {
    collide::<C>(act_add, act_add, &[0, 1, 2, 3, 4, 5]);
}
fn q4_both_add_the_same_device<C: Carrier>() {
    collide::<C>(act_add_first, act_add_first, &[0, 1, 2, 3, 4]);
}
fn q4_add_remove<C: Carrier>() {
    collide::<C>(act_add, act_remove::<C, 2>, &[0, 1, 3, 4]);
}
fn q4_remove_remove_different_people<C: Carrier>() {
    collide::<C>(act_remove::<C, 2>, act_remove::<C, 3>, &[0, 1]);
}
fn q4_remove_remove_same_person<C: Carrier>() {
    collide::<C>(act_remove::<C, 2>, act_remove::<C, 2>, &[0, 1, 3]);
}
/// The junior admin's removals and additions fall with them.
fn q4_senior_removes_an_admin_who_is_busy<C: Carrier>() {
    collide::<C>(act_remove::<C, 1>, act_remove::<C, 2>, &[0, 2, 3]);
    collide::<C>(act_remove::<C, 1>, act_add, &[0, 2, 3]);
}

fn q4_message_before_the_key_it_needs<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let k1 = w.rooms[0].rotate().unwrap();
    let k2 = w.rooms[0].rotate().unwrap();
    let m = w.rooms[0].seal(b"early bird").unwrap();
    let b = &mut w.rooms[1];
    give(b, &m);
    give(b, &m);
    give(b, &[k2]);
    assert_eq!((b.pending_count(), b.opened.len()), (2, 0));
    give(b, &[k1]);
    assert!(has(b, "early bird"));
    w.no_failures_in(1);
}
impl<C: Carrier> World<C> {
    fn no_failures_in(&self, i: usize) {
        assert_eq!(self.rooms[i].failures, vec![]);
    }
}

/// Random rooms: offline islands, adds, removals, re-adds, leaving, reloads, partial syncs.
/// With `ghosts`, stale copies of devices also keep acting on what they knew when copied.
fn storm<C: Carrier>(seed: u64, ghosts: bool) -> (usize, usize) {
    let mut dice = Dice(seed);
    let mut w = World::<C>::new(4, 4);
    let cards: Vec<CardOf<C>> = (0..4).map(|_| w.outsider()).collect();
    let mut stale: Vec<Room<C>> = Vec::new();
    let mut by_ghost: BTreeSet<OpId> = BTreeSet::new();
    let mut count = 0;
    for _ in 0..60 {
        let haunted = ghosts && !stale.is_empty() && dice.below(4) == 0;
        let i = dice.below(if haunted { stale.len() } else { w.rooms.len() });
        let room_for_more = ghosts && stale.len() < 3;
        let mut new_ghost = None;
        let r = if haunted { &mut stale[i] } else { &mut w.rooms[i] };
        let members: Vec<DeviceId> = r.members().into_iter().collect();
        let inside = members.contains(&r.me);
        let news = match dice.below(12) {
            0..=1 if inside => {
                let c = cards[dice.below(cards.len())].clone();
                r.add(vec![c], true).into_iter().collect()
            }
            2..=3 if inside && members.len() > 2 => {
                r.remove(vec![members[dice.below(members.len())]]).into_iter().collect()
            }
            4..=6 if inside => {
                count += 1;
                r.seal(format!("m{count}").as_bytes()).unwrap()
            }
            7 => r.repair().unwrap(),
            8 => {
                *r = copy(r);
                vec![]
            }
            _ if haunted => vec![],
            9 if room_for_more => {
                new_ghost = Some(copy(r));
                vec![]
            }
            _ => {
                let mut some: Vec<_> =
                    w.log.iter().filter(|_| dice.below(2) == 0).cloned().collect();
                dice.shuffle(&mut some);
                give(r, &some);
                vec![]
            }
        };
        stale.extend(new_ghost);
        if haunted {
            by_ghost.extend(news.iter().map(|e| e.id()));
        }
        w.log.extend(news);
    }
    w.settle(&mut dice);
    let members = w.rooms[0].members();
    for i in 0..w.rooms.len() {
        if members.contains(&w.id(i)) {
            w.say(i, "end");
        }
    }
    w.settle(&mut dice);
    w.agree(&members);
    if !ghosts {
        w.no_failures();
    }

    let judge = &w.rooms[0];
    let mut lost = 0;
    for e in &w.log {
        match &e.body {
            Body::Sealed { key, .. } => {
                let id = e.id();
                let then = judge.members_at(&e.deps);
                // If no remaining member was given the key, nobody can pass it on.
                let reachable = judge.key_holders(key).intersection(&members).next().is_some();
                lost += usize::from(!reachable && !members.is_empty());
                for r in &w.rooms {
                    let read = r.opened.contains_key(&id);
                    if members.contains(&r.me) && reachable {
                        assert!(read, "seed {seed}: a member cannot read {id:?}");
                    }
                    if read && !then.contains(&r.me) {
                        // Allowed only if someone the sender had not heard from gave it the key,
                        // and rightly took it for a member then (say, its removal was void).
                        let gave: Vec<_> = given_to::<C>(&w.log, *key, r.me).collect();
                        assert!(!gave.is_empty());
                        for g in gave {
                            assert!(
                                !judge.had_seen(&e.deps, &g.id()),
                                "seed {seed}: unsafe key used"
                            );
                            let added = matches!(&g.body, Body::Control { change: Change::Add { cards, .. }, .. }
                                if cards.iter().any(|c| c.device == r.me));
                            assert!(
                                added || judge.members_at(&g.deps).contains(&r.me),
                                "seed {seed}: key given to someone known to be out"
                            );
                        }
                    }
                }
            }
            // Nobody is in only because a ghost of a removed device let them in.
            Body::Control { change: Change::Add { cards, .. }, .. }
                if by_ghost.contains(&e.id())
                    && !members.contains(&e.author)
                    && !removed_knowingly::<C>(&w, judge, e) =>
            {
                for c in cards.iter().filter(|c| members.contains(&c.device)) {
                    let other = w.log.iter().any(|o| {
                        (!by_ghost.contains(&o.id())
                            || members.contains(&o.author)
                            || removed_knowingly::<C>(&w, judge, o))
                            && matches!(&o.body, Body::Control { change: Change::Add { cards, .. }, .. }
                                if cards.iter().any(|x| x.device == c.device))
                    });
                    assert!(other, "seed {seed}: a removed device's stale copy let someone in");
                }
            }
            _ => {}
        }
    }
    (count, lost)
}
/// Did whoever removed this entry's author know of the entry? Then what it did rightly stands.
fn removed_knowingly<C: Carrier>(w: &World<C>, judge: &Room<C>, e: &EntryOf<C>) -> bool {
    w.log.iter().any(|r| {
        matches!(&r.body, Body::Control { change: Change::Remove(who), .. } if who.contains(&e.author))
            && judge.had_seen(&r.deps, &e.id())
    })
}
/// Entries that gave this key to this device, or by which it made the key itself.
fn given_to<C: Carrier>(
    log: &[EntryOf<C>],
    key: KeyId,
    who: DeviceId,
) -> impl Iterator<Item = &EntryOf<C>> {
    log.iter().filter(move |e| match &e.body {
        Body::Control { keys, packets, proofs, .. } => {
            !proofs.is_empty()
                && keys.contains(&key)
                && (e.author == who || packets.iter().any(|p| p.0 == who))
        }
        _ => false,
    })
}
fn storms<C: Carrier>(ghosts: bool) {
    let runs = if cfg!(target_arch = "wasm32") { 15 } else { 300 };
    let (mut sent, mut lost) = (0, 0);
    for seed in 0..runs {
        let (s, l) = storm::<C>(seed, ghosts);
        sent += s;
        lost += l;
    }
    println!(
        "ghosts {ghosts}: {runs} rooms, {sent} messages, {lost} known only to people since removed"
    );
}
fn q4_storm<C: Carrier>() {
    storms::<C>(false);
}
fn q4_storm_with_stale_copies<C: Carrier>() {
    storms::<C>(true);
}

fn q5_save_and_reload<C: Carrier>() {
    let mut w = World::<C>::new(2, 1);
    for i in [0, 1, 0] {
        w.rooms = w.rooms.iter().map(copy).collect();
        let e = w.rooms[i].rotate().unwrap();
        w.log.push(e);
        w.say(i, "hello");
        w.sync();
    }
    assert!(w.rooms.iter().all(|r| r.opened.len() == 3));
    w.no_failures();
}

// --- one device, two states ---------------------------------------------------------------

/// Returns how many packets failed before everything was readable again.
fn old_backup<C: Carrier>() -> usize {
    let mut w = World::<C>::new(3, 1);
    let old = copy(&w.rooms[1]);
    for i in [1, 0, 2, 1, 0] {
        let e = w.rooms[i].rotate().unwrap();
        w.log.push(e);
        w.say(i, &format!("lost {i}"));
        w.sync();
    }
    w.rooms[1] = old;
    w.sync();
    w.settle(&mut Dice(1));
    assert_eq!(w.rooms[1].opened.len(), 5, "reads everything again, its own included");
    // And both ways from here on.
    for i in [1, 0, 2, 1] {
        let e = w.rooms[i].rotate().unwrap();
        w.log.push(e);
        w.say(i, "later");
        w.settle(&mut Dice(2));
    }
    assert!(w.rooms.iter().all(|r| r.opened.len() == 9));
    w.rooms.iter().map(|r| r.failures.len()).sum()
}
fn two_copies<C: Carrier>() -> usize {
    let mut w = World::<C>::new(3, 1);
    let tab = copy(&w.rooms[1]);
    w.rooms.push(tab);
    for i in [1, 3, 3, 1, 0, 3, 2, 1] {
        let e = w.rooms[i].rotate().unwrap(); // the tabs have not seen each other's
        w.log.push(e);
        w.say(i, &format!("by {i}"));
        if i == 0 {
            w.settle(&mut Dice(3));
        }
    }
    w.settle(&mut Dice(4));
    assert!(w.rooms.iter().all(|r| r.opened.len() == 8), "everybody reads everything");
    w.rooms.iter().map(|r| r.failures.len()).sum()
}

/// A member whose address does not work must not stop a removal or a message.
fn one_bad_address_blocks_nobody<C: Carrier>(bad: C::Address) {
    let mut w = World::<C>::new(3, 1);
    let (r, _) = Room::<C>::new_device();
    let mallory = signing_key();
    let card = Card::new(&mallory, 0, bad);
    drop(r);
    // Whether the bad address shows at the invitation or later, the room carries on.
    let _ = w.rooms[0].add(vec![card], false).map(|e| w.log.push(e));
    let gone = w.id(2);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    w.log.push(e);
    w.say(0, "carry on");
    w.sync();
    assert!(has(&w.rooms[1], "carry on") && !has(&w.rooms[2], "carry on"));
}
/// The same when the bad address was there from the start.
fn one_bad_founding_address_blocks_nobody<C: Carrier>(bad: C::Address) {
    let (mut a, _) = Room::<C>::new_device();
    let (mut b, card) = Room::<C>::new_device();
    let e = a.create(vec![card, Card::new(&signing_key(), 0, bad)], vec![]).unwrap();
    b.follow(e.room);
    b.receive(e);
    let sent = a.seal(b"hello").unwrap();
    assert_eq!(sent.len(), 1, "the founding key serves");
    give(&mut b, &sent);
    let back = b.seal(b"hello yourself").unwrap();
    assert!(back.len() <= 2, "at most one key change to find out");
    give(&mut a, &back);
    assert!(has(&b, "hello") && has(&a, "hello yourself"));
    assert_eq!(b.seal(b"again").unwrap().len(), 1, "and it does not repeat");
}
/// Bob gives up his old address while a key is on its way to it.
fn a_key_sent_to_an_old_address_is_repaired<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let e = w.rooms[0].rotate().unwrap();
    w.log.push(e);
    w.say(0, "in flight");
    let e = w.rooms[1].refresh().unwrap();
    w.log.push(e);
    w.rooms[1].carrier.forget_old();
    w.settle(&mut Dice(7));
    assert!(has(&w.rooms[1], "in flight"));
}
/// Device 0 adds X. Device 1, not knowing, adds X too and removes it again. X is out.
fn a_removal_beats_an_addition_it_had_not_seen<C: Carrier>() {
    for seed in 0..20 {
        let mut w = World::<C>::new(3, 2);
        let card = w.outsider();
        let x = card.device;
        let e = w.rooms[0].add(vec![card.clone()], false).unwrap();
        w.log.push(e);
        let e = w.rooms[1].add(vec![card], false).unwrap();
        w.log.push(e);
        let e = w.rooms[1].remove(vec![x]).unwrap();
        w.log.push(e);
        w.settle(&mut Dice(seed));
        w.agree(&w.ids(&[0, 1, 2]));
    }
}
/// Mallory seals a different key to Bob than to the rest, under one key id.
fn hostile_two_keys_under_one_id<C: Carrier>() {
    let mut w = World::<C>::new(4, 1);
    let bob = w.id(1);
    let Body::Control { change: Change::Create { cards, .. }, .. } = &w.log[0].body else {
        unreachable!()
    };
    let address = cards[1].address.clone();
    let mut before = copy(&w.rooms[3]);
    let mut e = w.rooms[3].rotate().unwrap();
    let info = packet_info(&e.context(), &e.author, &bob);
    let other = before.carrier.send(bob, &address, &info, &[5; 32]).unwrap();
    let Body::Control { packets, .. } = &mut e.body else { unreachable!() };
    packets.iter_mut().filter(|p| p.0 == bob).for_each(|p| p.1 = other.clone());
    w.rooms[1].receive(e);
    assert_eq!(w.rooms[1].failures.len(), 1);
    assert_eq!(w.rooms[1].failures[0].2, "key does not match its id", "it opened, and was refused");
    assert_eq!(w.rooms[1].key_ids().len(), 1);
}
fn signing_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&seal_trial::aead::random())
}

// --- binding and replay ---------------------------------------------------------------------

fn tampering_with_any_bound_field_fails<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let e = w.rooms[0].rotate().unwrap();
    let (b, c) = (w.id(1), w.id(2));
    let opens = |w: &World<C>, at: usize, as_: DeviceId, e: &EntryOf<C>| {
        keys_from_log(&mut copy(&w.rooms[at]).carrier, as_, std::slice::from_ref(e)).len()
    };
    assert_eq!(opens(&w, 1, b, &e), 1, "untouched, it opens");

    let other = World::<C>::new(3, 1);
    let mut bad: Vec<(&str, EntryOf<C>)> = Vec::new();
    let mut change = |what, f: &dyn Fn(&mut EntryOf<C>)| {
        let mut x = e.clone();
        f(&mut x);
        bad.push((what, x));
    };
    change("room", &|x| x.room = other.log[0].room);
    change("sender", &|x| x.author = c);
    change("position", &|x| x.seq += 1);
    change("history", &|x| x.deps = vec![e.id()]);
    change("change", &|x| {
        let Body::Control { change, .. } = &mut x.body else { unreachable!() };
        *change = Change::Remove(vec![c]);
    });
    change("key id", &|x| {
        let Body::Control { keys, .. } = &mut x.body else { unreachable!() };
        keys[0].0[0] ^= 1;
    });
    for (what, x) in &bad {
        assert_eq!(opens(&w, 1, b, x), 0, "{what} is bound");
    }
    // Recipient: Bob's packet relabelled as Carol's, opened with Bob's own keys.
    let mut x = e.clone();
    let Body::Control { packets, .. } = &mut x.body else { unreachable!() };
    packets.iter_mut().filter(|p| p.0 == b).for_each(|p| p.0 = DeviceId([9; 32]));
    assert_eq!(opens(&w, 1, DeviceId([9; 32]), &x), 0, "recipient is bound");

    // Messages.
    w.log.push(e.clone());
    w.say(0, "hello");
    w.sync();
    let m = w.log.last().unwrap().clone();
    assert!(w.rooms[1].try_open(&m).is_some());
    let bad: [(&str, fn(&mut EntryOf<C>)); 6] = [
        ("room", |x| x.room.0[0] ^= 1),
        ("sender", |x| x.author.0[0] ^= 1),
        ("position", |x| x.seq += 1),
        ("history", |x| x.deps.clear()),
        ("nonce", |x| {
            let Body::Sealed { nonce, .. } = &mut x.body else { unreachable!() };
            nonce[0] ^= 1;
        }),
        ("text", |x| {
            let Body::Sealed { text, .. } = &mut x.body else { unreachable!() };
            text[0] ^= 1;
        }),
    ];
    for (what, f) in bad {
        let mut x = m.clone();
        f(&mut x);
        assert!(w.rooms[1].try_open(&x).is_none(), "{what} is bound");
    }
}

/// A member copies someone's packet into an entry of their own, here or in another room.
fn replayed_packets_do_not_open<C: Carrier>() {
    let mut w = World::<C>::new(3, 3);
    let real = w.rooms[0].rotate().unwrap();
    let Body::Control { packets: stolen, .. } = &real.body else { unreachable!() };
    let to_bob = stolen.iter().find(|p| p.0 == w.id(1)).unwrap().1.clone();
    let mut fake = w.rooms[2].rotate().unwrap();
    let bob = w.id(1);
    let Body::Control { packets, .. } = &mut fake.body else { unreachable!() };
    packets.iter_mut().filter(|p| p.0 == bob).for_each(|p| p.1 = to_bob.clone());
    w.rooms[1].receive(fake);
    assert_eq!(w.rooms[1].failures.len(), 1);
    // The real one still opens afterwards: a failure must not disturb the state.
    w.rooms[1].receive(real);
    assert_eq!((w.rooms[1].failures.len(), w.rooms[1].key_ids().len()), (1, 2));

    // The whole entry handed to a member of another room, or of the same room twice.
    let mut other = World::<C>::new(2, 1);
    let foreign = w.log[0].clone();
    other.rooms[1].receive(foreign);
    assert_eq!((other.rooms[1].rejected.len(), other.rooms[1].key_ids().len()), (1, 1));
}

// --- hostile members --------------------------------------------------------------------------

/// Control entry written by hand, as a hostile but correctly signing author could.
fn raw<C: Carrier>(
    w: &World<C>,
    author: DeviceId,
    deps: Vec<OpId>,
    change: Change<C::Address>,
    keys: Vec<KeyId>,
) -> EntryOf<C> {
    let lie = matches!(change, Change::Missing);
    let proofs = keys.iter().filter(|_| !lie).map(|_| [0; 16]).collect();
    let body = Body::Control { change, keys, proofs, packets: vec![] };
    Entry { room: w.log[0].room, author, seq: 1000, deps, body }
}

/// Mallory makes a key, gives it to some, and sends rubbish to others while claiming she did not.
fn hostile_false_claim_to_have_shared<C: Carrier>() {
    for victims in [1, 2, 3] {
        let mut w = World::<C>::new(4, 1);
        let before = copy(&w.rooms[3]);
        let mut e = w.rooms[3].rotate().unwrap();
        w.rooms[3] = before; // she carries on from the entry as altered below
        let ids: Vec<DeviceId> = (0..victims).map(|i| w.id(i)).collect();
        let Body::Control { packets, .. } = &mut e.body else { unreachable!() };
        let junk = packets.iter().find(|p| p.0 != ids[0]).unwrap().1.clone();
        packets.iter_mut().filter(|p| ids.contains(&p.0)).for_each(|p| p.1 = junk.clone());
        if victims > 1 {
            // The junk must be junk for its real recipient too.
            let other = World::<C>::new(5, 1);
            let Body::Control { packets: far, .. } = &other.log[0].body else { unreachable!() };
            packets.iter_mut().filter(|p| ids.contains(&p.0)).for_each(|p| p.1 = far[1].1.clone());
        }
        w.log.push(e);
        w.sync();
        for i in 0..4 {
            w.say(i, "hello");
        }
        w.settle(&mut Dice(5));
        for r in &w.rooms {
            assert_eq!(r.opened.len(), sealed::<C>(&w.log), "all readable in the end");
        }
        assert!(w.rooms[0].failures.iter().all(|f| f.1 == w.id(3)), "and we know who did it");
    }
}

/// Saying "I never got it" must not make a key look safe once the liar is removed.
fn hostile_false_claim_to_lack_a_key<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let old = w.rooms[0].key_ids();
    let deps = vec![w.log[0].id()];
    let lie = raw(&w, w.id(2), deps, Change::Missing, old.iter().copied().collect());
    w.log.push(lie);
    w.sync();
    assert!(w.rooms[0].rejected.is_empty(), "the lie is well formed");
    let gone = w.id(2);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    w.log.push(e);
    w.sync();
    w.say(1, "secret");
    w.sync();
    assert!(has(&w.rooms[0], "secret") && !has(&w.rooms[2], "secret"));
    let Body::Sealed { key, .. } = &w.log.last().unwrap().body else { unreachable!() };
    assert!(!old.contains(key));
    // A stale device that never got the removal's key must not fall back to the old one either.
    let mut w2 = World::<C>::new(3, 1);
    let old = w2.rooms[0].key_ids();
    let deps = vec![w2.log[0].id()];
    let lie = raw(&w2, w2.id(2), deps, Change::Missing, old.iter().copied().collect());
    w2.log.push(lie);
    w2.sync();
    let gone = w2.id(2);
    let mut e = w2.rooms[0].remove(vec![gone]).unwrap();
    let Body::Control { packets, .. } = &mut e.body else { unreachable!() };
    packets.clear();
    w2.rooms[1].receive(e);
    assert!(w2.rooms[1].needs_rotation());
    w.agree(&w.ids(&[0, 1]));
}

/// A removed member who can see the log keeps claiming the room's new keys as hers, to spoil them.
fn hostile_claims_on_keys_she_never_had<C: Carrier>() {
    let mut w = World::<C>::new(4, 1);
    let before = vec![w.log[0].id()];
    let gone = w.id(3);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    let Body::Control { keys, .. } = &e.body else { unreachable!() };
    let new_key = keys[0];
    w.log.push(e);
    w.sync();
    // Backdated, so it looks like she had not seen her removal.
    let spoil = raw(&w, gone, before, Change::Rotate, vec![new_key]);
    w.log.push(spoil);
    w.sync();
    assert!(!w.rooms[0].needs_rotation() && !w.rooms[1].needs_rotation());
    w.say(1, "fine");
    assert!(matches!(&w.log.last().unwrap().body, Body::Sealed { key, .. } if *key == new_key));
}

/// Everything a removed admin might try, with and without pretending not to know.
fn hostile_removed_admin_tries_to_get_back<C: Carrier>() {
    for seed in 0..20 {
        let mut w = World::<C>::new(4, 3); // 0 and 1 admins, 2 = Mallory, admin; 3 ordinary
        let mallory = 2;
        let mut stale = copy(&w.rooms[mallory]);
        let friend = w.outsider();
        let friend2 = w.outsider();
        let gone = w.id(mallory);
        let e = w.rooms[1].remove(vec![gone]).unwrap();
        w.log.push(e.clone());
        w.say(1, "after");

        // Openly, after her removal.
        let me = w.id(mallory);
        let (_, own) = Room::<C>::new_device();
        for change in
            [Change::Add { cards: vec![own.clone()], admin: true }, Change::Rotate, Change::Forward]
        {
            let keys =
                if matches!(change, Change::Add { .. }) { vec![] } else { vec![KeyId([7; 32])] };
            let open = raw(&w, me, vec![e.id()], change, keys);
            let id = open.id();
            w.rooms[0].receive(e.clone());
            w.rooms[0].receive(open.clone());
            assert!(w.rooms[0].rejected.contains_key(&id));
            w.log.push(open);
        }
        // Backdated: a stale copy that adds a friend as admin, who then acts in turn.
        w.log.push(stale.add(vec![friend.clone()], true).unwrap());
        let ordinary = w.id(3);
        w.log.push(stale.remove(vec![ordinary]).unwrap());
        w.log.extend(stale.seal(b"still here").unwrap());
        let mut f = copy(&w.rooms[4]);
        give(&mut f, &w.log[w.log.len() - 4..]);
        give(&mut f, &w.log[..1]);
        assert!(f.members().contains(&f.me), "the friend believes she is in");
        w.log.push(f.add(vec![friend2.clone()], true).unwrap());
        w.log.extend(f.seal(b"me too").unwrap());

        w.settle(&mut Dice(seed));
        for i in [0, 1, 3] {
            assert_eq!(w.rooms[i].members(), w.ids(&[0, 1, 3]), "seed {seed}");
            w.say(i, "members only");
        }
        w.settle(&mut Dice(seed + 100));
        for i in [0, 1, 3] {
            assert!(has(&w.rooms[i], "after") && has(&w.rooms[i], "members only"));
        }
        for i in [2, 4, 5] {
            assert!(!has(&w.rooms[i], "after") && !has(&w.rooms[i], "members only"));
        }
    }
}

fn hostile_overreach_is_refused<C: Carrier>() {
    let mut w = World::<C>::new(4, 2); // 0 founder, 1 admin, 2 and 3 ordinary
    let deps = vec![w.log[0].id()];
    let (_, stranger) = Room::<C>::new_device();
    let k = || vec![KeyId([7; 32])];
    let add = |c: &CardOf<C>| Change::Add { cards: vec![c.clone()], admin: false };
    let mut forged = stranger.clone();
    forged.device = DeviceId(signing_key().verifying_key().to_bytes());
    let mut broken = stranger.clone();
    broken.sig.truncate(10);
    let found = Change::Create { salt: [0; 32], cards: vec![stranger.clone()], admins: vec![] };
    let tries = [
        ("ordinary member adds", raw(&w, w.id(2), deps.clone(), add(&stranger), vec![])),
        (
            "ordinary member removes",
            raw(&w, w.id(2), deps.clone(), Change::Remove(vec![w.id(3)]), k()),
        ),
        (
            "admin removes the founder",
            raw(&w, w.id(1), deps.clone(), Change::Remove(vec![w.id(0)]), k()),
        ),
        ("card not signed by its device", raw(&w, w.id(1), deps.clone(), add(&forged), vec![])),
        ("card with half a signature", raw(&w, w.id(1), deps.clone(), add(&broken), vec![])),
        (
            "new address for someone else",
            raw(&w, w.id(1), deps.clone(), Change::NewCard(stranger.clone()), vec![]),
        ),
        ("outsider speaks", raw(&w, stranger.device, deps.clone(), Change::Rotate, k())),
        ("second founding", raw(&w, w.id(1), vec![], found, k())),
        ("no history", raw(&w, w.id(1), vec![], Change::Rotate, k())),
        ("no keys", raw(&w, w.id(1), deps.clone(), Change::Rotate, vec![])),
        ("repeated key", raw(&w, w.id(1), deps.clone(), Change::Forward, [k(), k()].concat())),
        ("empty removal", raw(&w, w.id(1), deps.clone(), Change::Remove(vec![]), k())),
        (
            "empty add",
            raw(&w, w.id(1), deps.clone(), Change::Add { cards: vec![], admin: true }, vec![]),
        ),
        (
            "repeated deps",
            raw(&w, w.id(1), [deps.clone(), deps.clone()].concat(), Change::Rotate, k()),
        ),
    ];
    let all = w.ids(&[0, 1, 2, 3]);
    for (what, e) in tries {
        let id = e.id();
        w.rooms[0].receive(e.clone());
        assert!(w.rooms[0].rejected.contains_key(&id), "{what}");
        // Anything built on it is refused as well.
        let on_top = raw(&w, w.id(1), vec![id], Change::Rotate, k());
        let id = on_top.id();
        w.rooms[0].receive(on_top);
        assert!(w.rooms[0].rejected.contains_key(&id), "on top of: {what}");
    }
    assert_eq!(w.rooms[0].members(), all);
    w.say(0, "unharmed");
    w.sync();
    assert!(has(&w.rooms[3], "unharmed"));
}

/// An admin re-adds a device with its old address, hoping keys go where an old thief can read.
fn hostile_old_address_does_not_come_back<C: Carrier>() {
    let mut w = World::<C>::new(3, 2);
    let Body::Control { change: Change::Create { cards, .. }, .. } = &w.log[0].body else {
        unreachable!()
    };
    let old = cards[2].clone();
    let e = w.rooms[2].refresh().unwrap();
    w.log.push(e);
    w.sync();
    w.rooms[2].carrier.forget_old();
    let who = w.id(2);
    let e = w.rooms[1].remove(vec![who]).unwrap();
    w.log.push(e);
    w.sync();
    w.rooms.iter_mut().for_each(|r| r.carrier.restart(None));
    let e = w.rooms[1].add(vec![old], false).unwrap();
    w.log.push(e);
    w.say(1, "welcome back");
    w.sync();
    assert!(has(&w.rooms[2], "welcome back"), "the newest address was used");
}

/// More loose ends than an entry may name.
fn hostile_flood_of_loose_ends<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let deps = vec![w.log[0].id()];
    for i in 0..400u32 {
        let mut k = [0; 32];
        k[..4].copy_from_slice(&i.to_be_bytes());
        w.log.push(raw(&w, w.id(2), deps.clone(), Change::Rotate, vec![KeyId(k)]));
    }
    w.sync();
    let gone = w.id(2);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    w.log.push(e);
    w.say(0, "still going");
    w.sync();
    w.say(1, "yes");
    w.sync();
    assert!(has(&w.rooms[1], "still going") && has(&w.rooms[0], "yes"));
    assert!(!has(&w.rooms[2], "still going"));
}

/// Real entries with bytes flipped, dropped or added, sent under a member's own name.
fn hostile_malformed_bytes<C: Carrier>() {
    let mut w = World::<C>::new(4, 1);
    let card = w.outsider();
    let e = w.rooms[0].add(vec![card], false).unwrap();
    w.log.push(e);
    let gone = w.id(2);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    w.log.push(e);
    w.say(0, "real");
    w.sync();
    let e = w.rooms[1].refresh().unwrap();
    w.log.push(e);
    w.sync();
    let mut dice = Dice(6);
    let (mut parsed, mallory) = (0, w.id(3));
    let expect = w.ids(&[0, 1, 3, 4]);
    let runs = if cfg!(target_arch = "wasm32") { 2_000 } else { 20_000 };
    for _ in 0..runs {
        let mut raw = w.log[dice.below(w.log.len())].to_bytes();
        for _ in 0..=dice.below(3) {
            let at = dice.below(raw.len());
            match dice.below(4) {
                0 => raw.truncate(at.max(1)),
                1 => raw.insert(at, dice.next() as u8),
                _ => raw[at] = dice.next() as u8,
            }
        }
        if let Ok(mut e) = EntryOf::<C>::from_bytes(&raw) {
            parsed += 1;
            e.author = mallory;
            w.rooms[1].receive(e);
        }
    }
    println!("{parsed} of {runs} mangled entries still parsed");
    let mut now = w.rooms[1].members();
    now.insert(mallory); // she may have removed herself
    assert_eq!(now, expect);
    w.say(0, "fine");
    w.sync();
    assert!(has(&w.rooms[1], "fine"));
}

// --- what the rules cannot stop -----------------------------------------------------------------

fn limit_a_backdated_message_is_shown_but_marked<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let mut stale = copy(&w.rooms[2]);
    let gone = w.id(2);
    let e = w.rooms[0].remove(vec![gone]).unwrap();
    w.log.push(e);
    w.sync();
    let sent = stale.seal(b"I wrote this before you removed me").unwrap();
    give(&mut w.rooms[0], &sent);
    assert!(has(&w.rooms[0], "I wrote this before you removed me"));
    assert!(w.rooms[0].is_late(&sent[0]));
}
fn limit_a_member_can_force_key_changes<C: Carrier>() {
    let mut w = World::<C>::new(3, 1);
    let mut changes = 0;
    for _ in 0..5 {
        w.sync();
        let keys: Vec<KeyId> = w.rooms[0].key_ids().into_iter().collect();
        let deps =
            vec![w.log.iter().rfind(|e| matches!(e.body, Body::Control { .. })).unwrap().id()];
        let lie = raw(&w, w.id(2), deps, Change::Missing, keys);
        w.log.push(lie);
        w.sync();
        let before = w.log.len();
        w.say(0, "x");
        changes += w.log.len() - before - 1;
    }
    assert_eq!(changes, 5, "every complaint costs a key change");
}

// --- what a thief gets --------------------------------------------------------------------------

/// Bob's log holds keys from before and after he last changed his own. Returns, of all keys sent
/// to him, how many a thief opens with a recorded log and Bob's long-lived keys, stolen later.
fn log_then_theft<C: Carrier>(refresh: bool) -> (usize, usize) {
    let mut w = World::<C>::new(3, 1);
    let rotate = |w: &mut World<C>, by: usize, n: usize| {
        for _ in 0..n {
            let e = w.rooms[by].rotate().unwrap();
            w.log.push(e);
            w.sync();
        }
    };
    rotate(&mut w, 0, 5);
    if refresh {
        let e = w.rooms[1].refresh().unwrap();
        w.log.push(e);
        w.sync();
        w.rooms[1].carrier.forget_old();
    } else {
        rotate(&mut w, 1, 1);
    }
    rotate(&mut w, 0, 5);
    let sent = w.log.iter().filter(|e| e.author != w.id(1)).count();
    let mut thief = w.rooms[1].carrier.long_lived_keys_only();
    let from_others: Vec<_> = w.log.iter().filter(|e| e.author != w.id(1)).cloned().collect();
    let mut got = keys_from_log(&mut thief, w.id(1), &from_others);
    // The live state is on the device too. What did it add?
    let mut live = copy(&w.rooms[1]).carrier;
    got.extend(keys_from_log(&mut live, w.id(1), &from_others));
    (got.len(), sent)
}

/// A thief copies Bob's whole state and leaves. Can the copy read keys made afterwards?
fn copy_then<C: Carrier>(bob_acts: fn(&mut Room<C>) -> Option<EntryOf<C>>) -> bool {
    let mut w = World::<C>::new(3, 1);
    let e = w.rooms[0].rotate().unwrap();
    w.log.push(e);
    w.sync();
    let mut thief = copy(&w.rooms[1]);
    w.log.extend(bob_acts(&mut w.rooms[1]));
    w.sync();
    let e = w.rooms[0].rotate().unwrap();
    w.log.push(e);
    w.say(0, "for bob only");
    w.sync();
    assert!(has(&w.rooms[1], "for bob only"));
    give(&mut thief, &w.log);
    has(&thief, "for bob only")
}

macro_rules! suite {
    ($module:ident, $carrier:ty; $($name:ident)*; $($own:item)*) => {
        mod $module {
            #[allow(unused_imports)]
            use super::*;
            #[cfg(target_arch = "wasm32")]
            use wasm_bindgen_test::wasm_bindgen_test as test;
            type C = $carrier;
            $(#[test] fn $name() { super::$name::<C>(); })*
            $($own)*
        }
    };
}
macro_rules! both {
    ($($names:tt)*) => {
        #[cfg(feature = "hpke")]
        suite!(hpke, seal_trial::carrier::sealed::Sealed; $($names)*;
            #[test]
            fn an_old_backup_heals_without_a_single_failure() {
                assert_eq!(old_backup::<C>(), 0);
            }
            #[test]
            fn two_copies_of_one_device_work() {
                assert_eq!(two_copies::<C>(), 0);
            }
            #[test]
            fn a_worthless_address_blocks_nobody() {
                one_bad_address_blocks_nobody::<C>([0; 32]);
                one_bad_founding_address_blocks_nobody::<C>([0; 32]);
            }
            #[test]
            fn thief_with_log_and_key() {
                assert_eq!(log_then_theft::<C>(false), (11, 11), "all of it");
                assert_eq!(log_then_theft::<C>(true), (5, 11), "only since the last new address");
            }
            #[test]
            fn thief_with_a_copy() {
                assert!(copy_then::<C>(|_| None), "reads on while Bob does nothing");
                assert!(copy_then::<C>(|b| b.rotate().ok()), "a new room key by Bob does not help");
                assert!(!copy_then::<C>(|b| b.refresh().ok()), "a new address does");
            }
        );
        #[cfg(feature = "panda")]
        suite!(panda, seal_trial::carrier::session::Session; $($names)*;
            #[test]
            fn an_old_backup_heals_after_failures() {
                let n = old_backup::<C>();
                println!("{n} packets failed on the way");
                assert!(n > 0);
            }
            #[test]
            fn two_copies_of_one_device_clash_then_heal() {
                let n = two_copies::<C>();
                println!("{n} packets failed on the way");
                assert!(n > 0);
            }
            #[cfg(not(target_arch = "wasm32"))] // sleeps
            #[test]
            fn an_expired_address_blocks_nobody() {
                one_bad_address_blocks_nobody::<C>(C::short_lived_address());
                one_bad_founding_address_blocks_nobody::<C>(C::short_lived_address());
            }
            #[test]
            fn thief_with_log_and_key() {
                assert_eq!(log_then_theft::<C>(false), (6, 11), "until Bob next sent a key himself");
                println!("with refresh: {:?}", log_then_theft::<C>(true));
            }
            #[test]
            fn thief_with_a_copy() {
                assert!(copy_then::<C>(|_| None), "reads on while Bob does nothing");
                assert!(!copy_then::<C>(|b| b.rotate().ok()), "a new room key by Bob heals");
                assert!(copy_then::<C>(|b| b.refresh().ok()), "a new address does not");
            }
        );
    };
}
both! {
    q1_group_with_a_second_device
    q2_newcomer_reads_history
    q3_removed_member_is_locked_out
    q4_add_add
    q4_both_add_the_same_device
    q4_add_remove
    q4_remove_remove_different_people
    q4_remove_remove_same_person
    q4_senior_removes_an_admin_who_is_busy
    q4_message_before_the_key_it_needs
    q4_storm
    q4_storm_with_stale_copies
    q5_save_and_reload
    a_key_sent_to_an_old_address_is_repaired
    a_removal_beats_an_addition_it_had_not_seen
    hostile_two_keys_under_one_id
    tampering_with_any_bound_field_fails
    replayed_packets_do_not_open
    hostile_false_claim_to_have_shared
    hostile_false_claim_to_lack_a_key
    hostile_claims_on_keys_she_never_had
    hostile_removed_admin_tries_to_get_back
    hostile_overreach_is_refused
    hostile_old_address_does_not_come_back
    hostile_flood_of_loose_ends
    hostile_malformed_bytes
    limit_a_backdated_message_is_shown_but_marked
    limit_a_member_can_force_key_changes
}

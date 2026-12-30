//! The same questions put to OpenMLS 0.10. Tests named `gap_*` pass when the gap is present.
use openmls::prelude::*;
use seal_trial::mls::*;
use sha2::{Digest, Sha256};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

struct Peer {
    dev: Device,
    group: MlsGroup,
}
impl Peer {
    fn key(&self) -> RoomKey {
        self.dev.room_key(&self.group)
    }
    fn apply(&mut self, c: &MlsMessageOut) -> Result<(), String> {
        self.dev.apply(&mut self.group, c)
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .group
            .members()
            .map(|m| String::from_utf8(m.credential.serialized_content().to_vec()).unwrap())
            .collect();
        v.sort();
        v
    }
}

fn four() -> Vec<Peer> {
    let devs: Vec<Device> = ["alice", "bob", "carol1", "carol2"].map(Device::new).into();
    let mut group = devs[0].create();
    let kps: Vec<KeyPackage> = devs[1..].iter().map(|d| d.key_package()).collect();
    let (_, welcome) = devs[0].add(&mut group, &kps);
    let mut groups = vec![group];
    groups.extend(devs[1..].iter().map(|d| d.join(&welcome)));
    devs.into_iter().zip(groups).map(|(dev, group)| Peer { dev, group }).collect()
}

#[test]
fn q1_three_members_one_with_two_devices() {
    let peers = four();
    for p in &peers {
        let sealed = seal(&p.key(), b"hello");
        assert!(peers.iter().all(|q| open(&q.key(), &sealed).unwrap() == b"hello"));
    }
}

#[test]
fn gap_q2_newcomer_cannot_read_history_without_our_own_key_archive() {
    let mut p = four();
    let old_key = p[0].key();
    let old = seal(&old_key, b"history");
    let dave = Device::new("dave");
    let (commit, welcome) = {
        let Peer { dev, group } = &mut p[0];
        dev.add(group, &[dave.key_package()])
    };
    for q in &mut p[1..] {
        q.apply(&commit).unwrap();
    }
    let group = dave.join(&welcome);
    let dave = Peer { dev: dave, group };
    assert!(open(&dave.key(), &old).is_none());
    // Our layer: Alice seals the archive of old room keys under the new one.
    let archive = seal(&p[0].key(), &old_key);
    let got: RoomKey = open(&dave.key(), &archive).unwrap().try_into().unwrap();
    assert_eq!(open(&got, &old).unwrap(), b"history");
}

#[test]
fn q3_removed_member_cannot_open_later_messages() {
    let mut p = four();
    let commit = {
        let Peer { dev, group } = &mut p[0];
        dev.remove(group, &["carol1", "carol2"])
    };
    let after = seal(&p[0].key(), b"after");
    let before_keys: Vec<RoomKey> = p[2..].iter().map(|c| c.key()).collect();
    for q in &mut p[1..] {
        q.apply(&commit).unwrap();
    }
    assert_eq!(open(&p[1].key(), &after).unwrap(), b"after");
    assert!(before_keys.iter().all(|k| open(k, &after).is_none()));
    assert!(
        !p[2].group.is_active()
            && p[2].group.export_secret(p[2].dev.provider.crypto(), "room", b"", 32).is_err()
    );
}

type Act = fn(&mut Peer, &mut Vec<Device>) -> (MlsMessageOut, Option<MlsMessageOut>);

fn add_one(
    p: &mut Peer,
    name: &str,
    waiting: &mut [Device],
) -> (MlsMessageOut, Option<MlsMessageOut>) {
    let d = waiting.iter().find(|d| who(d) == name).unwrap();
    let (c, w) = p.dev.add(&mut p.group, &[d.key_package()]);
    (c, Some(w))
}
fn who(d: &Device) -> String {
    let kp = d.key_package();
    String::from_utf8(kp.leaf_node().credential().serialized_content().to_vec()).unwrap()
}
fn add_dave(p: &mut Peer, w: &mut Vec<Device>) -> (MlsMessageOut, Option<MlsMessageOut>) {
    add_one(p, "dave", w)
}
fn add_erin(p: &mut Peer, w: &mut Vec<Device>) -> (MlsMessageOut, Option<MlsMessageOut>) {
    add_one(p, "erin", w)
}
fn drop_c1(p: &mut Peer, _: &mut Vec<Device>) -> (MlsMessageOut, Option<MlsMessageOut>) {
    (p.dev.remove(&mut p.group, &["carol1"]), None)
}
fn drop_c2(p: &mut Peer, _: &mut Vec<Device>) -> (MlsMessageOut, Option<MlsMessageOut>) {
    (p.dev.remove(&mut p.group, &["carol2"]), None)
}

/// Two admins commit apart. Shows the fork, then heals it with rules OpenMLS does not have:
/// lowest hash wins, losers rewind a whole-store snapshot, and the lost change is done again.
fn fork(x: Act, y: Act, expect: &[&str]) {
    let mut p = four();
    let mut waiting = vec![Device::new("dave"), Device::new("erin")];
    let id = p[0].group.group_id().clone();
    let snaps: Vec<Vec<u8>> = p.iter().map(|q| q.dev.snapshot()).collect();
    let (ca, _) = x(&mut p[0], &mut waiting);
    let (cb, _) = y(&mut p[1], &mut waiting);
    let sealed_a = seal(&p[0].key(), b"from alice's side");
    let sealed_b = seal(&p[1].key(), b"from bob's side");

    // The fork: neither side can take the other's change or read its messages.
    let ea = p[0].apply(&cb).unwrap_err();
    p[1].apply(&ca).unwrap_err();
    assert!(ea.contains("WrongEpoch"), "{ea}");
    assert!(open(&p[0].key(), &sealed_b).is_none() && open(&p[1].key(), &sealed_a).is_none());

    // Healing.
    let hash = |m: &MlsMessageOut| Sha256::digest(m.to_bytes().unwrap()).to_vec();
    let a_wins = hash(&ca) < hash(&cb);
    let (win, lose, winner, redo) = if a_wins { (0, 1, &ca, y) } else { (1, 0, &cb, x) };
    let lost_key = p[lose].key(); // must be kept and shared, or its messages are gone
    p[lose].group = p[lose].dev.rewind(&snaps[lose], &id);
    for i in 0..4 {
        if i != win {
            p[i].apply(winner).unwrap();
        }
    }
    let (again, _) = redo(&mut p[lose], &mut waiting);
    for i in 0..4 {
        if i != lose && p[i].group.is_active() {
            p[i].apply(&again).unwrap();
        }
    }
    let live: Vec<&Peer> = p.iter().filter(|q| q.group.is_active()).collect();
    for q in &live {
        assert_eq!(q.names(), expect);
        assert_eq!(q.key(), live[0].key());
    }
    let lost = if a_wins { &sealed_b } else { &sealed_a };
    assert!(open(&p[win].key(), lost).is_none(), "OpenMLS alone never recovers these");
    assert!(open(&lost_key, lost).is_some());
}

#[test]
fn gap_q4_add_add_forks() {
    fork(add_dave, add_erin, &["alice", "bob", "carol1", "carol2", "dave", "erin"]);
}
#[test]
fn gap_q4_add_remove_forks() {
    fork(add_dave, drop_c1, &["alice", "bob", "carol2", "dave"]);
}
#[test]
fn gap_q4_remove_remove_forks() {
    fork(drop_c1, drop_c2, &["alice", "bob"]);
}

#[test]
fn gap_q4_commits_out_of_order_are_refused() {
    let mut p = four();
    let (c1, c2) = {
        let Peer { dev, group } = &mut p[0];
        let a = dev.remove(group, &["carol1"]);
        (a, dev.remove(group, &["carol2"]))
    };
    assert!(p[1].apply(&c2).is_err());
    p[1].apply(&c1).unwrap();
    assert!(p[1].apply(&c1).is_err(), "a duplicate is an error, not a no-op");
    p[1].apply(&c2).unwrap();
    assert_eq!(p[0].key(), p[1].key());
}

#[test]
fn q5_save_and_reload() {
    let mut p = four();
    let id = p[1].group.group_id().clone();
    let bytes = p[1].dev.save();
    let dev = Device::load(&bytes);
    let group = MlsGroup::load(dev.provider.storage(), &id).unwrap().unwrap();
    p[1] = Peer { dev, group };
    assert_eq!(p[0].key(), p[1].key());
    let c = {
        let Peer { dev, group } = &mut p[1];
        dev.remove(group, &["carol1"])
    };
    p[0].apply(&c).unwrap();
    assert_eq!(p[0].key(), p[1].key());
}

//! What p2panda-encryption 0.8.3 does by itself, through its own `EncryptionGroup` and its own
//! test orderer. Tests named `gap_*` pass when the gap is present.
use p2panda_encryption::Rng;
use p2panda_encryption::data_scheme::test_utils::network::init_group_state;
use p2panda_encryption::data_scheme::{EncryptionGroup as G, GroupError, GroupOutput};

macro_rules! text {
    ($out:expr) => {
        $out.iter().find_map(|o| match o {
            GroupOutput::Application { plaintext } => Some(plaintext.clone()),
            _ => None,
        })
    };
}

#[test]
fn plain_use_works() {
    let rng = Rng::default();
    let [a, b, c, d] = init_group_state([0, 1, 2, 3], &rng);
    let (a, m0) = G::create(a, vec![0, 1, 2], &rng).unwrap();
    let (b, _) = G::receive(b, &m0).unwrap();
    let (c, _) = G::receive(c, &m0).unwrap();
    let (a, m1) = G::send(a, b"old", &rng).unwrap();
    let (a, m2) = G::add(a, 3, &rng).unwrap();
    // Newcomer gets the entries in log order and reads history.
    let (d, _) = G::receive(d, &m0).unwrap();
    let (d, _) = G::receive(d, &m1).unwrap();
    let (_d, out) = G::receive(d, &m2).unwrap();
    assert_eq!(text!(out).unwrap(), b"old");
    let (a, m3) = G::remove(a, 2, &rng).unwrap();
    let (_a, m4) = G::send(a, b"new", &rng).unwrap();
    let mut c = c;
    for m in [&m1, &m2, &m3] {
        c = G::receive(c, m).unwrap().0;
    }
    assert!(matches!(G::receive(c, &m4), Err(GroupError::UnknownGroupSecret(_))));
    let mut b = b;
    for m in [&m1, &m2, &m3] {
        b = G::receive(b, m).unwrap().0;
    }
    assert_eq!(text!(G::receive(b, &m4).unwrap().1).unwrap(), b"new");
}

/// Alice removes Carol while Bob removes Dave. The shared "latest" key is one a removed person has.
#[test]
fn gap_remove_remove_leaves_a_removed_member_reading() {
    let rng = Rng::default();
    let [a, b, c, d] = init_group_state([0, 1, 2, 3], &rng);
    let (a, m0) = G::create(a, vec![0, 1, 2, 3], &rng).unwrap();
    let (b, _) = G::receive(b, &m0).unwrap();
    let (c, _) = G::receive(c, &m0).unwrap();
    let (d, _) = G::receive(d, &m0).unwrap();
    let (a, ra) = G::remove(a, 2, &rng).unwrap();
    let (b, rb) = G::remove(b, 3, &rng).unwrap();
    let (a, _) = G::receive(a, &rb).unwrap();
    let (b, _) = G::receive(b, &ra).unwrap();
    assert_eq!(a.secrets.latest().unwrap().id(), b.secrets.latest().unwrap().id());
    let used = a.secrets.latest().unwrap().id();
    // Everybody, removed or not, has seen both removals.
    let (c, _) = G::receive(c, &ra).unwrap();
    let (c, _) = G::receive(c, &rb).unwrap();
    let (d, _) = G::receive(d, &rb).unwrap();
    let (d, _) = G::receive(d, &ra).unwrap();
    let (_, secret) = G::send(a, b"after both removals", &rng).unwrap();
    let carol = G::receive(c, &secret).map(|r| text!(r.1));
    let dave = G::receive(d, &secret).map(|r| text!(r.1));
    let readers = [carol, dave].into_iter().filter(|r| matches!(r, Ok(Some(_)))).count();
    assert_eq!(readers, 1, "exactly one removed person still reads (key {:02x?})", &used[..4]);
}

/// Alice adds Dave while Bob removes Carol. Dave is a member but never gets Bob's new key.
#[test]
fn gap_add_remove_leaves_the_newcomer_locked_out() {
    let rng = Rng::default();
    let [a, b, c, d] = init_group_state([0, 1, 2, 3], &rng);
    let (a, m0) = G::create(a, vec![0, 1, 2], &rng).unwrap();
    let (b, _) = G::receive(b, &m0).unwrap();
    let (_c, _) = G::receive(c, &m0).unwrap();
    let (a, add) = G::add(a, 3, &rng).unwrap();
    let (b, rem) = G::remove(b, 2, &rng).unwrap();
    let (_a, _) = G::receive(a, &rem).unwrap();
    let (b, _) = G::receive(b, &add).unwrap();
    let mut d = d;
    for m in [&m0, &add, &rem] {
        d = G::receive(d, m).unwrap().0;
    }
    assert!(G::members(&b).unwrap().contains(&3));
    let (_, m) = G::send(b, b"hello dave", &rng).unwrap();
    let used = b_key(&m);
    assert!(!d.secrets.contains(&used), "Dave was never given the key");
    let got = G::receive(d, &m).map(|r| text!(r.1));
    println!("Dave gets: {got:?}");
    assert!(!matches!(got, Ok(Some(_))));
}

fn b_key<M: p2panda_encryption::traits::GroupMessage<usize, O, D>, O, D>(m: &M) -> [u8; 32]
where
    D: p2panda_encryption::traits::GroupMembership<usize, O>,
{
    match m.content() {
        p2panda_encryption::traits::GroupMessageContent::Application {
            group_secret_id, ..
        } => group_secret_id,
        _ => panic!("not a message"),
    }
}

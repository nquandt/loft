//! Question 9. `cargo test --profile speed --test speed -- --nocapture --test-threads=1`, or `./wasm.sh speed`.
use openmls::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use println as say;
use seal_trial::carrier::{Carrier, sealed::Sealed, session::Session};
use seal_trial::mls;
use seal_trial::rules::*;
use vodozemac::olm::{Account, OlmMessage, SessionConfig};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{console_log as say, wasm_bindgen_test as test};
use web_time::Instant;

const N: usize = 10_000;
const TEXT: &[u8] = b"See you at the station at half past six?";

fn time<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let out = f();
    say!("{what:<58} {:>9.2} ms", t.elapsed().as_secs_f64() * 1000.0);
    out
}

fn room_messages<C: Carrier>(name: &str) {
    let (mut a, _) = Room::<C>::new_device();
    let (mut b, card) = Room::<C>::new_device();
    let e = a.create(vec![card], vec![]).unwrap();
    b.follow(e.room);
    b.receive(e);
    let sent: Vec<EntryOf<C>> =
        time(&format!("{name}: seal 10k"), || (0..N).flat_map(|_| a.seal(TEXT).unwrap()).collect());
    say!("  message entry {} bytes for {} of text", sent[0].to_bytes().len(), TEXT.len());
    time(&format!("{name}: open 10k (decrypt only)"), || {
        assert!(sent.iter().all(|e| b.try_open(e).is_some()))
    });
    time(&format!("{name}: receive 10k (check, hash, store, decrypt)"), || {
        sent.into_iter().for_each(|e| assert_eq!(b.receive(e).len(), 1))
    });
}

fn big_room<C: Carrier>(name: &str) {
    let (mut rooms, mut cards): (Vec<Room<C>>, Vec<_>) =
        (0..104).map(|_| Room::<C>::new_device()).unzip();
    let extra = cards.split_off(102);
    let new_person = cards.split_off(100);
    let ids: Vec<DeviceId> = cards.iter().map(|c| c.device).collect();
    let e = time(&format!("{name}: create, 100 devices"), || {
        rooms[0].create(cards.split_off(1), vec![ids[1]]).unwrap()
    });
    let (a, rest) = rooms.split_at_mut(1);
    let (a, b) = (&mut a[0], &mut rest[0]);
    b.follow(e.room);
    let size = |e: &EntryOf<C>| e.to_bytes().len();
    say!("  entry {} bytes, saved state {} bytes", size(&e), a.save().len());
    time(&format!("{name}: one device takes the create"), || b.receive(e));
    let e =
        time(&format!("{name}: add a person (2 devices)"), || a.add(new_person, false).unwrap());
    say!("  entry {} bytes", size(&e));
    time(&format!("{name}: one member takes the add"), || b.receive(e));
    let e = time(&format!("{name}: remove a person (2 devices)"), || {
        a.remove(ids[50..52].to_vec()).unwrap()
    });
    say!("  entry {} bytes", size(&e));
    time(&format!("{name}: one member takes the removal"), || b.receive(e));
    let e = time(&format!("{name}: remove, by someone who never sent keys"), || {
        b.remove(ids[60..62].to_vec()).unwrap()
    });
    say!("  entry {} bytes", size(&e));
    a.receive(e);
    assert_eq!((a.members().len(), a.failures.len(), b.failures.len()), (98, 0, 0));
    time(&format!("{name}: 200 key changes for 98 devices"), || {
        (0..200).for_each(|_| drop(a.rotate().unwrap()))
    });
    let e = time(&format!("{name}: add 2 devices, handing over 200+ old keys"), || {
        a.add(extra, false).unwrap()
    });
    say!("  entry {} bytes, {} keys", size(&e), a.key_ids().len());
}

#[test]
fn rooms_hpke() {
    room_messages::<Sealed>("hpke");
    big_room::<Sealed>("hpke");
}
#[test]
fn rooms_p2panda() {
    room_messages::<Session>("p2panda");
    big_room::<Session>("p2panda");
}

/// Base mode (what we use, with the log signature on top) against auth mode.
#[test]
fn hpke_modes() {
    use hpke::kem::{Kem, X25519HkdfSha256 as K};
    use hpke::{OpModeR, OpModeS, single_shot_open, single_shot_seal};
    type A = hpke::aead::ChaCha20Poly1305;
    type F = hpke::kdf::HkdfSha256;
    let (sender, sender_pub) = K::gen_keypair();
    let (to, to_pub) = K::gen_keypair();
    let auth = OpModeS::<K>::Auth((sender, sender_pub.clone()));
    let modes = [("base", OpModeS::Base, OpModeR::Base), ("auth", auth, OpModeR::Auth(sender_pub))];
    for (name, s, r) in modes {
        let sent: Vec<_> = time(&format!("hpke {name} mode: seal 1000 keys"), || {
            (0..1000)
                .map(|_| single_shot_seal::<A, F, K>(&s, &to_pub, &[1; 32], &[2; 32], b"").unwrap())
                .collect()
        });
        time(&format!("hpke {name} mode: open 1000 keys"), || {
            for (e, c) in &sent {
                single_shot_open::<A, F, K>(&r, &to, e, &[1; 32], c, b"").unwrap();
            }
        });
    }
}

#[test]
fn messages_mls_and_olm() {
    let (da, db) = (mls::Device::new("a"), mls::Device::new("b"));
    let mut ga = da.create();
    let (_, w) = da.add(&mut ga, &[db.key_package()]);
    let mut gb = db.join(&w);
    let sent: Vec<MlsMessageOut> = time("OpenMLS own messages: seal 10k", || {
        (0..N).map(|_| ga.create_message(&da.provider, &da.signer, TEXT).unwrap()).collect()
    });
    time("OpenMLS own messages: open 10k", || {
        for m in sent {
            let m = mls::wire(&m).try_into_protocol_message().unwrap();
            gb.process_message(&db.provider, m).unwrap();
        }
    });

    let alice = Account::new();
    let mut bob = Account::new();
    bob.generate_one_time_keys(1);
    let k = *bob.one_time_keys().values().next().unwrap();
    let mut s =
        alice.create_outbound_session(SessionConfig::version_1(), bob.curve25519_key(), k).unwrap();
    let OlmMessage::PreKey(m) = s.encrypt("x").unwrap() else { panic!() };
    let mut r = bob
        .create_inbound_session(SessionConfig::version_1(), alice.curve25519_key(), &m)
        .unwrap()
        .session;
    let sent: Vec<OlmMessage> =
        time("vodozemac: seal 10k", || (0..N).map(|_| s.encrypt(TEXT).unwrap()).collect());
    time("vodozemac: open 10k", || sent.iter().for_each(|m| assert!(r.decrypt(m).is_ok())));
}

#[test]
fn big_group_openmls() {
    let devs: Vec<mls::Device> = (0..102).map(|i| mls::Device::new(&format!("d{i}"))).collect();
    let mut ga = devs[0].create();
    let kps: Vec<KeyPackage> = devs[1..100].iter().map(|d| d.key_package()).collect();
    let (_, w) = time("OpenMLS: create, 100 devices", || devs[0].add(&mut ga, &kps));
    say!("  welcome {} bytes, saved state {} bytes", mls::wire_size(&w), devs[0].snapshot().len());
    let mut gb = time("OpenMLS: one device joins", || devs[1].join(&w));
    let kps: Vec<KeyPackage> = devs[100..].iter().map(|d| d.key_package()).collect();
    let (c, w) = time("OpenMLS: add a person (2 devices)", || devs[0].add(&mut ga, &kps));
    say!("  commit {} bytes, welcome {} bytes", mls::wire_size(&c), mls::wire_size(&w));
    time("OpenMLS: one member takes the add", || devs[1].apply(&mut gb, &c).unwrap());
    let c =
        time("OpenMLS: remove a person (2 devices)", || devs[0].remove(&mut ga, &["d50", "d51"]));
    say!("  commit {} bytes", mls::wire_size(&c));
    time("OpenMLS: one member takes the removal", || devs[1].apply(&mut gb, &c).unwrap());
    assert_eq!(devs[0].room_key(&ga), devs[1].room_key(&gb));
}

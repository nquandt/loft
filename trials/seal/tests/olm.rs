//! Question 7: a two-person ratchet with vodozemac (Olm).
use std::collections::BTreeMap;

use vodozemac::Curve25519PublicKey as Key;
use vodozemac::olm::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn cfg() -> SessionConfig {
    SessionConfig::version_1()
}

/// Bob publishes prekeys and goes offline; Alice writes first.
fn first_message() -> (Account, Account, Session, OlmMessage) {
    let alice = Account::new();
    let mut bob = Account::new();
    bob.generate_one_time_keys(5);
    let one_time = *bob.one_time_keys().values().next().unwrap();
    bob.mark_keys_as_published();
    let mut s = alice.create_outbound_session(cfg(), bob.curve25519_key(), one_time).unwrap();
    let m = s.encrypt("hi, you were away").unwrap();
    (alice, bob, s, m)
}

fn accept(me: &mut Account, from: Key, m: &OlmMessage) -> InboundCreationResult {
    let OlmMessage::PreKey(p) = m else { panic!("expected a first message") };
    me.create_inbound_session(cfg(), from, p).unwrap()
}

#[test]
fn first_message_to_someone_offline_then_both_ways() {
    let (alice, mut bob, mut a, m) = first_message();
    let got = accept(&mut bob, alice.curve25519_key(), &m);
    assert_eq!(got.plaintext, b"hi, you were away");
    let mut b = got.session;
    for i in 0..20 {
        let m = b.encrypt(format!("b{i}")).unwrap();
        assert_eq!(a.decrypt(&m).unwrap(), format!("b{i}").as_bytes());
        let m = a.encrypt(format!("a{i}")).unwrap();
        assert_eq!(b.decrypt(&m).unwrap(), format!("a{i}").as_bytes());
    }
    // The one-time key is spent: the same first message cannot be accepted twice.
    let OlmMessage::PreKey(p) = &m else { unreachable!() };
    assert!(bob.create_inbound_session(cfg(), alice.curve25519_key(), p).is_err());
}

#[test]
fn fallback_key_when_one_time_keys_run_out() {
    let alice = Account::new();
    let mut bob = Account::new();
    bob.generate_fallback_key();
    let k = *bob.fallback_key().values().next().unwrap();
    for _ in 0..2 {
        let mut s = alice.create_outbound_session(cfg(), bob.curve25519_key(), k).unwrap();
        let m = s.encrypt("x").unwrap();
        assert_eq!(accept(&mut bob, alice.curve25519_key(), &m).plaintext, b"x");
    }
}

#[test]
fn out_of_order_and_duplicates() {
    let (alice, mut bob, mut a, m) = first_message();
    let mut b = accept(&mut bob, alice.curve25519_key(), &m).session;
    let ms: Vec<OlmMessage> = (0..30).map(|i| a.encrypt(format!("{i}")).unwrap()).collect();
    for i in (0..30).rev() {
        assert_eq!(b.decrypt(&ms[i]).unwrap(), format!("{i}").as_bytes());
    }
    assert!(b.decrypt(&ms[3]).is_err(), "a duplicate is an error: keys are used once");
}

#[test]
fn limit_long_gaps_lose_messages() {
    let (alice, mut bob, mut a, m) = first_message();
    let mut b = accept(&mut bob, alice.curve25519_key(), &m).session;
    let ms: Vec<OlmMessage> = (0..100).map(|i| a.encrypt(format!("{i}")).unwrap()).collect();
    b.decrypt(&ms[99]).unwrap();
    let readable = ms[..99].iter().filter(|m| b.decrypt(m).is_ok()).count();
    println!("after jumping ahead 99 messages, {readable} of the 99 skipped ones still open");
    assert!(readable < 99);
}

#[test]
fn save_and_reload() {
    let (alice, mut bob, mut a, m) = first_message();
    let key = [7u8; 32];
    let sealed = bob.pickle().encrypt(&key);
    bob = Account::from_pickle(AccountPickle::from_encrypted(&sealed, &key).unwrap());
    let b = accept(&mut bob, alice.curve25519_key(), &m).session;
    let sealed = b.pickle().encrypt(&key);
    drop(b);
    let mut b = Session::from_pickle(SessionPickle::from_encrypted(&sealed, &key).unwrap());
    let m = a.encrypt("still here").unwrap();
    assert_eq!(b.decrypt(&m).unwrap(), b"still here");
}

/// Olm links two devices, not two people: one copy per other device, own devices included.
#[test]
fn several_devices_mean_one_copy_each() {
    let mut devices: BTreeMap<&str, Account> =
        ["alice1", "alice2", "bob1", "bob2"].into_iter().map(|n| (n, Account::new())).collect();
    let from = "alice1";
    let mut copies = Vec::new();
    for to in ["alice2", "bob1", "bob2"] {
        let d = devices.get_mut(to).unwrap();
        d.generate_one_time_keys(1);
        let (id, k) = (d.curve25519_key(), *d.one_time_keys().values().next().unwrap());
        d.mark_keys_as_published();
        let mut s = devices[from].create_outbound_session(cfg(), id, k).unwrap();
        copies.push((to, s.encrypt("same text").unwrap()));
    }
    let sender = devices[from].curve25519_key();
    for (to, m) in &copies {
        assert_eq!(accept(devices.get_mut(to).unwrap(), sender, m).plaintext, b"same text");
    }
    assert_eq!(copies.len(), 3);
    // A device added tomorrow has no session these copies were made for, so no history.
    let mut late = Account::new();
    let OlmMessage::PreKey(p) = &copies[1].1 else { panic!() };
    assert!(late.create_inbound_session(cfg(), sender, p).is_err());
}

/// Nobody hands out one-time keys without a server, so two people can pick the same one.
#[test]
fn limit_two_senders_can_take_the_same_one_time_key() {
    let mut bob = Account::new();
    bob.generate_one_time_keys(1);
    let k = *bob.one_time_keys().values().next().unwrap();
    let mut firsts = Vec::new();
    for sender in [Account::new(), Account::new()] {
        let mut s = sender.create_outbound_session(cfg(), bob.curve25519_key(), k).unwrap();
        firsts.push((sender.curve25519_key(), s.encrypt("hi").unwrap()));
    }
    assert_eq!(accept(&mut bob, firsts[0].0, &firsts[0].1).plaintext, b"hi");
    let OlmMessage::PreKey(p) = &firsts[1].1 else { panic!() };
    assert!(bob.create_inbound_session(cfg(), firsts[1].0, p).is_err());
}

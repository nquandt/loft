//! Entry points so each library's code is kept when measuring wasm size.
use wasm_bindgen::prelude::*;

#[cfg(any(feature = "hpke", feature = "panda"))]
fn roundtrip<C: crate::carrier::Carrier>() -> usize {
    use crate::rules::Room;
    let (mut a, _) = Room::<C>::new_device();
    let (mut b, card) = Room::<C>::new_device();
    let e = a.create(vec![card], vec![]).unwrap();
    b.follow(e.room);
    b.receive(e);
    for e in a.seal(b"hi").unwrap() {
        b.receive(e);
    }
    Room::<C>::load(&b.save()).unwrap().opened.len()
}

#[cfg(feature = "hpke")]
#[wasm_bindgen]
pub fn hpke_roundtrip() -> usize {
    roundtrip::<crate::carrier::sealed::Sealed>()
}

#[cfg(feature = "panda")]
#[wasm_bindgen]
pub fn panda_roundtrip() -> usize {
    roundtrip::<crate::carrier::session::Session>()
}

#[cfg(feature = "mls")]
#[wasm_bindgen]
pub fn mls_roundtrip() -> usize {
    use crate::mls::*;
    let (a, b) = (Device::new("a"), Device::new("b"));
    let mut ga = a.create();
    let (_, welcome) = a.add(&mut ga, &[b.key_package()]);
    let gb = b.join(&welcome);
    let sealed = seal(&a.room_key(&ga), b"hi");
    open(&b.room_key(&gb), &sealed).unwrap().len()
}

#[cfg(feature = "olm")]
#[wasm_bindgen]
pub fn olm_roundtrip() -> usize {
    use vodozemac::olm::*;
    let a = Account::new();
    let mut b = Account::new();
    b.generate_one_time_keys(1);
    let otk = *b.one_time_keys().values().next().unwrap();
    let mut s =
        a.create_outbound_session(SessionConfig::version_1(), b.curve25519_key(), otk).unwrap();
    let OlmMessage::PreKey(m) = s.encrypt("hi").unwrap() else {
        return 0;
    };
    let r = b.create_inbound_session(SessionConfig::version_1(), a.curve25519_key(), &m).unwrap();
    r.plaintext.len()
}

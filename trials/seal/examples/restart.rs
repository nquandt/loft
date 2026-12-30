//! `restart save FILE` then `restart load FILE`: both variants survive a real process restart.
use seal_trial::carrier::{Carrier, sealed::Sealed, session::Session};
use seal_trial::rules::Room;

fn save<C: Carrier>() -> [Vec<u8>; 2] {
    let (mut a, _) = Room::<C>::new_device();
    let (mut b, card) = Room::<C>::new_device();
    let e = a.create(vec![card], vec![]).unwrap();
    b.follow(e.room);
    b.receive(e);
    for e in a.seal(b"before the restart").unwrap() {
        b.receive(e);
    }
    [a.save(), b.save()]
}
fn load<C: Carrier>(name: &str, [a, b]: &[Vec<u8>; 2]) {
    let (mut a, mut b) = (Room::<C>::load(a).unwrap(), Room::<C>::load(b).unwrap());
    a.receive(b.rotate().unwrap()); // key delivery still works
    for e in a.seal(b"after the restart").unwrap() {
        b.receive(e);
    }
    let texts: Vec<_> = b.opened.values().map(|t| String::from_utf8_lossy(t)).collect();
    assert_eq!((texts.len(), a.failures.len()), (2, 0));
    println!("{name}, loaded by process {}: {texts:?}", std::process::id());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args[1] == "save" {
        let all = [save::<Sealed>(), save::<Session>()];
        std::fs::write(&args[2], serde_json::to_vec(&all).unwrap()).unwrap();
        println!("saved by process {}", std::process::id());
    } else {
        let all: [[Vec<u8>; 2]; 2] =
            serde_json::from_slice(&std::fs::read(&args[2]).unwrap()).unwrap();
        load::<Sealed>("hpke", &all[0]);
        load::<Session>("p2panda", &all[1]);
    }
}

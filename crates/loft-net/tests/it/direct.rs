//! A direct path of a real native program, seen from the wire. The peer is `attack::Raw`.

use loft_net::*;

use crate::{
    attack::{Raw, RawConn, greeted, victim_and_attacker},
    kit::*,
};

const READY: u16 = 40;
const OFFER: u16 = 41;
const ANSWER: u16 = 42;
const END: u16 = 44;

/// Reads all the time, as `Hub` does.
fn listen(mut connection: Connection) {
    tokio::spawn(async move { while connection.receive().await.is_ok() {} });
}

/// The kinds of the frames that come within some seconds, and the text of the last one with text.
async fn hear(conn: &mut RawConn, seconds: u64) -> (Vec<u16>, String) {
    let (mut kinds, mut last) = (Vec::new(), String::new());
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while let Ok(frame) = tokio::time::timeout_at(end, conn.read()).await {
        let (kind, rest) = postcard::take_from_bytes::<u16>(&frame).unwrap();
        if let (OFFER | ANSWER, Ok((_, text))) = (kind, postcard::from_bytes::<(u32, String)>(rest))
        {
            last = text;
        }
        kinds.push(kind);
    }
    (kinds, last)
}

fn frame(fields: &impl serde::Serialize) -> Vec<u8> {
    postcard::to_allocvec(fields).unwrap()
}

/// What a native program offers to a web app that says `ready`.
async fn offer_after(ready: &[u8]) -> (Vec<u16>, String) {
    let (net, mut events, raw) = victim_and_attacker().await;
    let (mut conn, seen) = greeted(&raw, &net, &mut events).await;
    listen(seen);
    conn.write(ready).await;
    // A stranger learns nothing, whatever it says.
    assert!(hear(&mut conn, 2).await.0.is_empty());
    net.allow_direct([peer(raw.seed).device].into());
    let heard = hear(&mut conn, 3).await;
    drop((net, events));
    heard
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_gets_an_offer_and_a_native_program_gets_none() {
    let (kinds, offer) = offer_after(&frame(&READY)).await;
    assert!(kinds.starts_with(&[READY, OFFER]), "{kinds:?} to a web app of the first version");
    assert!(offer.contains("a=fingerprint:sha-256") && offer.contains(" typ host"), "{offer}");
    let (kinds, _) = offer_after(&frame(&(READY, true))).await;
    assert_eq!(kinds, [READY], "to a native program, which iroh reaches itself");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_friend_who_offers_without_end_gets_few_answers() {
    let (_, offer) = offer_after(&frame(&READY)).await;
    let (chooser, answers) = ordered(3, 4);
    let (net, mut events) = local(answers).await;
    let raw = Raw::start(chooser).await;
    let mut conn = raw.dial(&net).await;
    let hello = conn.hello(&raw, raw.truth());
    conn.write(&hello).await;
    // The choice of this connection, which is for the side with the smaller key.
    conn.write(&frame(&1_u64)).await;
    conn.read().await;
    listen(connected(&mut events).await);
    net.allow_direct([peer(chooser).device].into());
    let begin = std::time::Instant::now();
    for number in 1..=200_u32 {
        conn.write(&frame(&(OFFER, number, &offer))).await;
    }
    assert!(begin.elapsed().as_secs() < 1);
    let (kinds, answer) = hear(&mut conn, 3).await;
    let count = |kind| kinds.iter().filter(|k| **k == kind).count();
    assert_eq!((count(ANSWER), count(END)), (1, 199));
    assert!(answer.contains(" typ host"), "{answer}");
}

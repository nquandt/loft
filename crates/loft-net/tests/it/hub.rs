use loft_net::*;

use crate::{kit::*, process::Process};

async fn hub(n: u8) -> Hub {
    let (connection_key, device_key) = (connection_key(n), device_key(n));
    let config =
        Config { connection_key, device_key, relays: Relays::None, limits: Limits::default() };
    Hub::start(config).await.unwrap()
}

async fn next(hub: &mut Hub) -> Incoming {
    within(20, "an event of the hub", hub.next()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hub_carries_messages_both_ways() {
    let (mut a, mut b) = (hub(1).await, hub(2).await);
    a.keep_connected([address(b.net()).await]);
    assert!(matches!(next(&mut a).await, Incoming::Connected(p) if p == peer(2)));
    assert!(matches!(next(&mut b).await, Incoming::Connected(p) if p == peer(1)));
    a.send(peer(2).device, blob(1));
    b.send(peer(1).device, blob(2));
    for (hub, from, len) in [(&mut a, 2, 2), (&mut b, 1, 1)] {
        match next(hub).await {
            Incoming::Message(device, message) => {
                assert_eq!((device, blob_len(&message)), (peer(from).device, len));
            }
            other => panic!("{other:?}"),
        }
    }
    b.close().await;
    assert!(matches!(next(&mut a).await, Incoming::Disconnected(d) if d == peer(2).device));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_connection_ends_before_the_new_one_begins() {
    let mut a = hub(1).await;
    let target = address(a.net()).await;
    let mut process = Process::start(2, &target).await;
    assert!(matches!(next(&mut a).await, Incoming::Connected(p) if p == peer(2)));
    process.signal("KILL").await;
    let (again, mut events) = local(2).await;
    again.connect(&target).await.unwrap();
    assert!(matches!(next(&mut a).await, Incoming::Disconnected(d) if d == peer(2).device));
    assert!(matches!(next(&mut a).await, Incoming::Connected(p) if p == peer(2)));
    let mut conn = connected(&mut events).await;
    a.send(peer(2).device, blob(3));
    assert_eq!(blob_len(&within(5, "blob", conn.receive()).await.unwrap()), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_for_which_too_much_waits_is_disconnected() {
    let mut a = hub(1).await;
    let (b, mut events) = local(2).await;
    b.connect(&address(a.net()).await).await.unwrap();
    // It is open, but nobody reads it.
    let _conn = connected(&mut events).await;
    assert!(matches!(next(&mut a).await, Incoming::Connected(_)));
    for _ in 0..40 {
        a.send(peer(2).device, blob(1_000_000));
    }
    assert!(matches!(next(&mut a).await, Incoming::Disconnected(d) if d == peer(2).device));
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_passes_beside_the_messages() {
    let (mut a, mut b) = (hub(1).await, hub(2).await);
    a.keep_connected([address(b.net()).await]);
    assert!(matches!(next(&mut a).await, Incoming::Connected(_)));
    assert!(matches!(next(&mut b).await, Incoming::Connected(_)));
    // The probe uses datagrams too.
    a.net().wake();
    a.send_voice(peer(2).device, b"hello");
    match next(&mut b).await {
        Incoming::Voice(from, frame) => {
            assert_eq!((from, &frame[..]), (peer(1).device, &b"hello"[..]))
        }
        other => panic!("{other:?}"),
    }
}

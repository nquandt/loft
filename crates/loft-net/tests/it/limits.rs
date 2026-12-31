use std::time::{Duration, Instant};

use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr, endpoint::presets};
use loft_net::*;
use tokio::time::{sleep, timeout};

use crate::kit::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_reader_slows_the_sender_and_loses_nothing() {
    let [(_a, _ea, a), (_b, _eb, mut b)] = pair(1, 2).await;
    let mut sent = 0;
    while let Ok(result) = timeout(Duration::from_secs(1), a.send(&blob(100_000))).await {
        result.unwrap();
        sent += 1;
        assert!(sent < 40, "the sender does not wait");
    }
    // Queue 1 MiB, send window and receive window 0.5 MiB each, and one frame at each end.
    assert!((10..=23).contains(&sent), "{sent} messages of 100 kB");
    for _ in 0..sent {
        assert_eq!(blob_len(&within(5, "blob", b.receive()).await.unwrap()), 100_000);
    }
    // The message that was given up was not sent in part.
    within(5, "send", a.send(&blob(3))).await.unwrap();
    assert_eq!(blob_len(&within(5, "blob", b.receive()).await.unwrap()), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_never_reads_is_dropped() {
    let limits = Limits { stall: Duration::from_secs(2), ..Limits::default() };
    let (a, mut events_a) = start(1, Relays::None, limits).await;
    let (b, mut events_b) = local(2).await;
    a.connect(&address(&b).await).await.unwrap();
    let (a, _b) = (connected(&mut events_a).await, connected(&mut events_b).await);
    let error = within(15, "stall", async {
        loop {
            if let Err(error) = a.send(&blob(100_000)).await {
                return error;
            }
        }
    });
    assert_eq!(error.await, SendError::Closed(Reason::Stalled));
    assert_eq!(disconnected(&mut events_a).await, (a.id(), Reason::Stalled));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_is_free_again_after_the_last_event() {
    let limits = Limits { connections: 1, ..Limits::default() };
    let (server, mut events) = start(1, Relays::None, limits).await;
    let target = address(&server).await;
    let (a, _ea) = local(2).await;
    let (b, _eb) = local(3).await;
    a.connect(&target).await.unwrap();
    let conn = connected(&mut events).await;
    assert!(b.connect(&target).await.is_err());
    drop(conn);
    disconnected(&mut events).await;
    let begin = Instant::now();
    let result = b.connect(&target).await;
    assert_eq!(result, Ok(peer(1)), "after {:?}", begin.elapsed());
    assert_eq!(connected(&mut events).await.peer(), peer(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_who_says_no_hello_is_dropped_and_blocks_nobody_for_long() {
    let limits = Limits { handshakes: 1, hello: Duration::from_secs(2), ..Limits::default() };
    let (server, mut events) = start(1, Relays::None, limits).await;
    let target = address(&server).await;
    let silent = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    let id = EndpointId::from_bytes(&target.connection_key.0).unwrap();
    let direct = target.direct.iter().copied().map(TransportAddr::Ip);
    let begin = Instant::now();
    let conn = silent.connect(EndpointAddr::from_parts(id, direct), ALPN).await.unwrap();

    let (a, _ea) = local(2).await;
    assert!(a.connect(&target).await.is_err(), "the only place is taken");
    within(5, "the end of the silent connection", conn.closed()).await;
    assert!(begin.elapsed() < Duration::from_secs(4));
    sleep(Duration::from_millis(100)).await;
    assert_eq!(a.connect(&target).await, Ok(peer(1)));
    assert_eq!(connected(&mut events).await.peer(), peer(2));
}

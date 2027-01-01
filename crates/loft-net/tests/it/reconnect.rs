use std::time::{Duration, Instant};

use loft_net::*;
use tokio::time::{sleep, timeout};

use crate::{kit::*, process::Process};

async fn assert_alive(a: &mut Connection, b: &mut Connection) {
    a.send(&blob(1)).await.unwrap();
    b.send(&blob(2)).await.unwrap();
    assert_eq!(blob_len(&within(5, "to b", b.receive()).await.unwrap()), 1);
    assert_eq!(blob_len(&within(5, "to a", a.receive()).await.unwrap()), 2);
}

/// Reads events until there is a connection and nothing happens for a while. Returns the
/// connections that are left. Without one it waits longer than the longest delay between attempts.
async fn settle(events: &mut Events, dropped: &[ConnectionId]) -> Vec<Connection> {
    let mut open: Vec<Connection> = Vec::new();
    loop {
        let patience = Duration::from_millis(if open.is_empty() { 15_000 } else { 1500 });
        let Ok(event) = timeout(patience, events.next()).await else { return open };
        match event.unwrap() {
            Event::Connected(conn) => open.push(conn),
            Event::Disconnected { id, .. } => {
                let before = open.len();
                open.retain(|c| c.id() != id);
                assert!(open.len() < before || dropped.contains(&id), "an end without a start");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_that_dial_each_other_keep_one_connection() {
    for _ in 0..8 {
        let (a, mut events_a) = local(1).await;
        let (b, mut events_b) = local(2).await;
        let (to_a, to_b) = (address(&a).await, address(&b).await);
        let (at_a, at_b) = tokio::join!(a.connect(&to_b), b.connect(&to_a));
        assert_eq!((at_a, at_b), (Ok(peer(2)), Ok(peer(1))));
        let (mut a_side, mut b_side) =
            tokio::join!(settle(&mut events_a, &[]), settle(&mut events_b, &[]));
        assert_eq!((a_side.len(), b_side.len()), (1, 1));
        assert_alive(&mut a_side[0], &mut b_side[0]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn both_sides_keep_dialing_and_still_have_one_connection() {
    let (a, mut events_a) = local(1).await;
    let (b, mut events_b) = local(2).await;
    let (to_a, to_b) = (address(&a).await, address(&b).await);
    a.keep_connected([to_b]);
    b.keep_connected([to_a]);
    let (mut old_a, mut old_b) = (vec![], vec![]);
    for _ in 0..3 {
        let (mut a_side, mut b_side) =
            tokio::join!(settle(&mut events_a, &old_a), settle(&mut events_b, &old_b));
        assert_eq!((a_side.len(), b_side.len()), (1, 1));
        assert_alive(&mut a_side[0], &mut b_side[0]).await;
        // Both see the end, and both dial again.
        (old_a, old_b) = (vec![a_side[0].id()], vec![b_side[0].id()]);
        drop(a_side);
        drop(b_side);
    }
}

/// The restarted side dials while the other side still believes in the old connection. It must
/// not wait until that times out, whichever side makes the choices.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_peer_replaces_its_old_connection_at_once() {
    let (small, large) = ordered(1, 2);
    for (server, client) in [(small, large), (large, small)] {
        let (net, mut events) = local(server).await;
        let target = address(&net).await;
        let mut child = Process::start(client, &target).await;
        let old = connected(&mut events).await;
        child.signal("KILL").await;

        let (again, _events) = local(client).await;
        let begin = Instant::now();
        again.connect(&target).await.unwrap();
        assert_eq!(disconnected(&mut events).await, (old.id(), Reason::Replaced));
        assert_eq!(connected(&mut events).await.peer(), peer(client));
        assert!(begin.elapsed() < Duration::from_secs(3), "{:?}", begin.elapsed());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_peer_is_dialed_again_through_the_relay() {
    let (_server, relays) = relay().await;
    let (a, mut events_a) = start(1, relays.clone(), Limits::default()).await;
    let (b, mut events_b) = start(2, relays.clone(), Limits::default()).await;
    a.keep_connected([Address::from(connection_key(2).public())]);
    let (first, _b) = (connected(&mut events_a).await, connected(&mut events_b).await);
    b.close().await;
    assert_eq!(disconnected(&mut events_a).await, (first.id(), Reason::ClosedThere));
    sleep(Duration::from_secs(1)).await;
    let (_b, mut events_b) = start(2, relays, Limits::default()).await;
    let (mut a, mut b) = (connected(&mut events_a).await, connected(&mut events_b).await);
    assert_alive(&mut a, &mut b).await;
}

/// Before that, whoever dials it waits for seconds.
async fn at_relay(net: &Net) {
    within(10, "a relay", async {
        while net.address().relays.is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_ends_a_long_wait() {
    let (_server, relays) = relay().await;
    // It refuses everyone, so the first attempt fails fast.
    let limits = Limits { connections: 0, ..Limits::default() };
    let (full, _full_events) = start(2, relays.clone(), limits).await;
    at_relay(&full).await;
    let long = Duration::from_secs(600);
    let limits = Limits { retry: (long, long), ..Limits::default() };
    let (a, mut events) = start(1, relays.clone(), limits).await;
    at_relay(&a).await;
    a.keep_connected([Address::from(connection_key(2).public())]);
    sleep(Duration::from_secs(1)).await;
    full.close().await;
    let (b, _events_b) = start(2, relays, Limits::default()).await;
    at_relay(&b).await;
    assert!(timeout(Duration::from_secs(1), events.next()).await.is_err());
    a.wake();
    let begin = Instant::now();
    connected(&mut events).await;
    assert!(begin.elapsed() < Duration::from_secs(3), "{:?}", begin.elapsed());
}

/// A stopped process is like a phone without network: nothing arrives, and nobody says goodbye.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "only Unix can pause a process")]
async fn a_dead_connection_is_noticed_and_comes_back() {
    let (net, mut events) = local(1).await;
    let mut child = Process::start(2, &address(&net).await).await;
    let conn = connected(&mut events).await;
    sleep(Duration::from_secs(1)).await;
    child.signal("STOP").await;
    let begin = Instant::now();
    assert_eq!(disconnected(&mut events).await, (conn.id(), Reason::Lost));
    let noticed = begin.elapsed();
    println!("noticed after {noticed:?}");
    assert!(noticed < Duration::from_secs(16), "{noticed:?}");
    child.signal("CONT").await;
    assert_eq!(connected(&mut events).await.peer(), peer(2));
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "only Unix can pause a process")]
async fn wake_notices_a_dead_connection_sooner_and_keeps_a_living_one() {
    let (net, mut events) = local(1).await;
    let target = address(&net).await;
    let _living = Process::start(3, &target).await;
    let _living_conn = connected(&mut events).await;
    let mut dead = Process::start(2, &target).await;
    let conn = connected(&mut events).await;
    // Past the packets of the start.
    sleep(Duration::from_secs(1)).await;
    dead.signal("STOP").await;
    sleep(Duration::from_millis(200)).await;
    net.wake();
    let begin = Instant::now();
    assert_eq!(disconnected(&mut events).await, (conn.id(), Reason::Lost));
    assert!(begin.elapsed() < Duration::from_secs(6), "{:?}", begin.elapsed());
    assert!(timeout(Duration::from_secs(1), events.next()).await.is_err());
}

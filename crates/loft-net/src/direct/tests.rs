use std::{net::SocketAddr, sync::Arc};

use loft_data::{DeviceId, SecretKey};
use n0_future::time::{Duration, Instant, sleep, timeout};
use tokio::sync::mpsc;

use super::{Inbound, Lane, Shared, Signal, rtc::weather};
use crate::*;

/// Reads all the time, as `Hub` does.
struct Side {
    net: Net,
    device: DeviceId,
    sender: Sender,
    direct: Arc<Shared>,
    received: mpsc::UnboundedReceiver<Message>,
}

async fn start(n: u8) -> (Net, Events) {
    let device_key = SecretKey::from_seed([n + 100; 32]);
    let connection_key = ConnectionSecret::from_seed([n; 32]);
    let (relays, limits) = (Relays::None, Limits::default());
    Net::start(Config { connection_key, device_key, relays, limits }).await.unwrap()
}

async fn side((net, mut events): (Net, Events)) -> Side {
    let Some(Event::Connected(mut connection)) = events.next().await else { panic!() };
    let (sender, device) = (connection.sender(), connection.peer().device);
    let (forward, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _events = events;
        while let Ok(message) = connection.receive().await {
            let _ = forward.send(message);
        }
    });
    Side { net, device, direct: sender.direct_state(), sender, received }
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(15), "{what}: not after 15 s");
        sleep(Duration::from_millis(10)).await;
    }
}

/// Two connected sides. The first one makes the offers. `device` is the one at the other end.
async fn pair(n: u8) -> [Side; 2] {
    let (mut a, mut b) = (start(n).await, start(n + 1).await);
    if a.0.connection_key() > b.0.connection_key() {
        std::mem::swap(&mut a, &mut b);
    }
    until("own address", || !b.0.address().direct.is_empty()).await;
    let mut address = b.0.address();
    address.direct.retain(SocketAddr::is_ipv4);
    a.0.connect(&address).await.unwrap();
    [side(a).await, side(b).await]
}

fn numbered(number: u32, size: usize) -> Message {
    let blob = [&number.to_be_bytes()[..], &vec![7; size]].concat();
    Message::MailboxAppend { address: MailboxAddress([1; 32]), blob }
}

fn number(message: &Message) -> u32 {
    let Message::MailboxAppend { blob, .. } = message else { panic!("{message:?}") };
    u32::from_be_bytes(blob[..4].try_into().unwrap())
}

fn allow(sides: &[Side; 2]) {
    for side in sides {
        side.net.allow_direct([side.device].into());
    }
}

async fn direct(sides: &[Side; 2]) {
    until("a direct path", || sides.iter().all(|side| side.direct.is_direct())).await;
}

/// Sends numbers in both directions, and checks that each arrives once and in order.
async fn talk(sides: &mut [Side; 2], first: u32, count: u32, size: usize) -> Duration {
    let begin = Instant::now();
    let send = async |to: Sender| {
        for n in first..first + count {
            to.send(&numbered(n, size)).await.unwrap();
        }
    };
    let hear = async |from: &mut Side| {
        for n in first..first + count {
            assert_eq!(number(&from.received.recv().await.unwrap()), n);
        }
    };
    let (to_b, to_a) = (sides[0].sender.clone(), sides[1].sender.clone());
    let [a, b] = sides;
    let all = async { tokio::join!(send(to_b), send(to_a), hear(a), hear(b)) };
    timeout(Duration::from_secs(20), all).await.expect("the messages do not arrive");
    begin.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_move_to_the_channel() {
    let mut sides = pair(1).await;
    talk(&mut sides, 0, 3, 10).await;
    allow(&sides);
    direct(&sides).await;
    for (size, count) in [(0, 50), (1_000_000, 5), (16 * 1024, 40)] {
        talk(&mut sides, 100, count, size).await;
    }
    for side in &sides {
        assert!(side.direct.is_direct());
        assert!(weather(&side.direct, |w| w.packets) > 350);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_loss_repeats_nothing_and_loses_nothing() {
    // Nothing gets through; only one side is not heard; only the other one is not.
    for (n, lost) in [(11, vec![0, 1]), (13, vec![0]), (15, vec![1])] {
        let mut sides = pair(n).await;
        allow(&sides);
        direct(&sides).await;
        talk(&mut sides, 0, 10, 100_000).await;
        for i in &lost {
            weather(&sides[*i].direct, |w| w.loses = true);
        }
        let took = talk(&mut sides, 10, 30, 50_000).await;
        assert!(took < Duration::from_secs(6), "{lost:?}: {took:?}");
        until("the relay", || sides.iter().all(|side| !side.direct.is_direct())).await;
        for i in lost {
            weather(&sides[i].direct, |w| w.loses = false);
        }
        talk(&mut sides, 40, 10, 100).await;
        direct(&sides).await;
        talk(&mut sides, 50, 10, 100_000).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_can_die_at_any_moment() {
    let pairs = [51, 53, 55, 57, 59].map(|n| tokio::spawn(die_often(n)));
    for pair in pairs {
        pair.await.unwrap();
    }
}

async fn die_often(n: u8) {
    let mut sides = pair(n).await;
    allow(&sides);
    let (mut next, mut deaths) = (0, 0);
    while deaths < 4 {
        // Without a pause, so that the change of the path is always in the middle of something.
        talk(&mut sides, next, 20, 30_000).await;
        next += 20;
        let side = &sides[deaths % 2];
        if side.direct.is_direct() {
            deaths += 1;
            let direct = side.direct.clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(u64::from(n) % 7)).await;
                // As if the browser said that the channel closed.
                (0..50).filter_map(|n| direct.lane(n)).for_each(|lane| lane.close());
            });
        } else {
            side.net.wake();
        }
    }
    talk(&mut sides, next, 20, 30_000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_said_to_a_device_that_is_not_allowed() {
    let sides = pair(31).await;
    // The one that makes the offers wants to, the other one does not know it.
    sides[0].net.allow_direct([sides[0].device].into());
    sleep(Duration::from_secs(1)).await;
    sides[0].net.wake();
    sleep(Duration::from_secs(4)).await;
    for side in &sides {
        assert_eq!(weather(&side.direct, |w| w.attempts), 0);
    }
    // An offer that comes too early is refused at once, and made again.
    allow(&sides);
    until("the first offer", || weather(&sides[0].direct, |w| w.attempts) > 0).await;
    sides[1].net.allow_direct([].into());
    sleep(Duration::from_millis(300)).await;
    let early = Instant::now();
    // And the end of a friendship ends the path.
    allow(&sides);
    direct(&sides).await;
    assert!(early.elapsed() < Duration::from_secs(12), "{:?}", early.elapsed());
    sides[1].net.allow_direct([].into());
    until("no path", || sides.iter().all(|side| !side.direct.is_direct())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attempts_that_fail_get_rare() {
    let mut sides = pair(41).await;
    for side in &sides {
        weather(&side.direct, |w| w.blocked = true);
    }
    allow(&sides);
    sleep(Duration::from_secs(8)).await;
    talk(&mut sides, 0, 3, 10).await;
    // At once and after 2 seconds. The next one is due 10 seconds later.
    assert_eq!(weather(&sides[0].direct, |w| w.attempts), 2);
    // Someone comes back to the app.
    sides[1].net.wake();
    weather(&sides[0].direct, |w| w.blocked = false);
    let direct = sides[0].direct.clone();
    let wait = until("the attempt after waking up", || direct.is_direct());
    timeout(Duration::from_secs(5), wait).await.unwrap();
}

#[tokio::test]
async fn a_lane_waits_for_the_reader_and_dies_of_too_much() {
    let (lane, mut packets) = Lane::new(1);
    lane.start_reading();
    let write = lane.write(&[1; 700 * 1024], Duration::from_millis(300));
    write.await;
    // The stall ended it, and all of it stays for the relay.
    lane.died().await;
    let (place, rest) = lane.rest();
    assert_eq!((place, rest.iter().map(Vec::len).sum::<usize>()), (0, 700 * 1024 + 4));
    let mut sent = 0;
    while let Ok(packet) = packets.try_recv() {
        sent += packet.len() - 1;
    }
    assert!(sent <= 512 * 1024, "{sent}");

    let (lane, _packets) = Lane::new(2);
    for _ in 0..33 {
        lane.arrived(&[vec![0], vec![1; 16 * 1024]].concat());
    }
    timeout(Duration::from_secs(1), lane.died()).await.expect("takes more than its window");
    let (lane, _packets) = Lane::new(3);
    lane.arrived(&[1, 5, 0]);
    timeout(Duration::from_secs(1), lane.died()).await.expect("takes a false confirmation");
}

#[test]
fn what_is_repeated_must_fit() {
    let (shared, ..) = Shared::new();
    let frame = |byte: u8| [&2_u32.to_be_bytes()[..], &[byte; 2]].concat();
    let mut inbound = Inbound::new(1, &shared);
    inbound.push(&frame(1)[..5]);
    assert!(inbound.rest(Signal::Rest(6, vec![1])).is_err(), "takes a gap");
    let mut again = frame(1);
    again.extend(frame(2));
    inbound.rest(Signal::Rest(0, again.clone())).unwrap();
    inbound.rest(Signal::Rest(0, again)).unwrap();
    inbound.rest(Signal::Back).unwrap();
    assert_eq!(inbound.frame().unwrap(), Some(vec![1; 2]));
    assert!(!inbound.is_over());
    assert_eq!(inbound.frame().unwrap(), Some(vec![2; 2]));
    assert!(inbound.is_over());

    let mut inbound = Inbound::new(1, &shared);
    inbound.push(&frame(1)[..5]);
    inbound.rest(Signal::Back).unwrap();
    assert!(inbound.frame().is_err(), "takes half a message");
}

#[test]
fn signals_survive_the_wire() {
    let signals = [
        Signal::Ready { native: false },
        Signal::Ready { native: true },
        Signal::Offer(1, "o".into()),
        Signal::Answer(2, "a".into()),
        Signal::Candidate(3, "{}".into()),
        Signal::End(4),
        Signal::Start(300),
        Signal::Rest(1 << 40, vec![0, 255]),
        Signal::Back,
    ];
    for signal in signals {
        let frame = signal.encode();
        assert!(Signal::decode(&frame).is_ok_and(|same| same == Some(signal)));
        // An older version skips it.
        assert!(matches!(Message::decode(&frame), Ok(None)));
    }
    // As the first web apps say it.
    assert_eq!(Signal::Ready { native: false }.encode(), [40]);
    assert!(matches!(Signal::decode(&[49]), Ok(Some(Signal::Unknown))));
    assert!(matches!(Signal::decode(&numbered(1, 1).encode().unwrap()), Ok(None)));
}

#[test]
fn the_fake_never_mixes_up_two_connections() {
    for _ in 0..1000 {
        let (shared, ..) = Shared::new();
        assert_eq!(weather(&shared, |w| w.attempts), 0);
        weather(&shared, |w| w.attempts = 1);
    }
}

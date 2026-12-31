use std::sync::Arc;

use n0_future::time::{Duration, timeout};
use tokio::{net::UdpSocket, sync::mpsc};

use super::{
    super::{Lane, News, NewsReceiver, Shared},
    Rtc,
    candidate::{self, Remote},
};

const STALL: Duration = Duration::from_secs(10);

struct Side {
    rtc: Rtc,
    lane: Arc<Lane>,
    news: NewsReceiver,
}

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

/// Nobody answers there.
const NO_STUN: &str = "127.0.0.1:9";

fn side(number: u32, stun: &'static str) -> Side {
    let (shared, _orders, news) = Shared::new();
    let (lane, packets) = Lane::new(number);
    lane.start_reading();
    Side { rtc: Rtc::with_stun(lane.clone(), packets, shared, stun), lane, news }
}

async fn next(side: &mut Side) -> News {
    timeout(Duration::from_secs(10), side.news.recv()).await.expect("no news").unwrap()
}

/// A description without the candidates, and those in the form in which browsers send them.
fn apart(sdp: &str) -> (String, Vec<String>) {
    let (candidates, rest): (Vec<_>, Vec<_>) =
        sdp.lines().partition(|line| line.starts_with("a=candidate:"));
    let json = |line: &str| {
        let candidate = line.trim_start_matches("a=");
        serde_json::json!({ "candidate": candidate, "sdpMid": "0", "sdpMLineIndex": 0 })
    };
    (rest.join("\r\n") + "\r\n", candidates.iter().map(|line| json(line).to_string()).collect())
}

async fn open() -> [Side; 2] {
    let (mut a, mut b) = (side(1, NO_STUN), side(1, NO_STUN));
    let (offer, for_b) = apart(&a.rtc.offer().await.unwrap());
    let (answer, for_a) = apart(&b.rtc.answer(&offer).await.unwrap());
    a.rtc.accept(&answer).await.unwrap();
    for (side, candidates) in [(&a, for_a), (&b, for_b)] {
        assert!(!candidates.is_empty());
        for json in candidates {
            side.rtc.candidate(&json).await;
        }
    }
    for side in [&mut a, &mut b] {
        assert!(matches!(next(side).await, News::Open(1)));
    }
    [a, b]
}

async fn read(lane: &Lane, len: usize) -> Vec<u8> {
    let mut all = Vec::new();
    while all.len() < len {
        let piece = timeout(Duration::from_secs(10), lane.read()).await.expect("nothing arrives");
        all.extend(piece);
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn both_directions_at_once_and_in_order() {
    let [a, b] = open().await;
    let frame: Vec<u8> = (0..900_000_u32).map(|n| (n % 251) as u8).collect();
    let send = async |lane: &Lane| {
        for _ in 0..8 {
            lane.write(&frame, STALL).await;
        }
    };
    let whole = [&900_000_u32.to_be_bytes()[..], &frame].concat().repeat(8);
    let check = async |lane: &Lane| assert!(read(lane, whole.len()).await == whole);
    tokio::join!(send(&a.lane), send(&b.lane), check(&a.lane), check(&b.lane));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_attempt_that_ends_says_so() {
    let mut a = side(7, NO_STUN);
    assert!(a.rtc.answer("v=0\r\nnot an offer").await.is_none());
    assert!(matches!(next(&mut a).await, News::Closed(7)));
    let mut a = side(8, NO_STUN);
    let offer = side(8, NO_STUN).rtc.offer().await.unwrap();
    let huge = offer.clone() + &"a=x\r\n".repeat(100_000);
    assert!(a.rtc.answer(&huge).await.is_none(), "takes a huge offer");
    assert!(matches!(next(&mut a).await, News::Closed(8)));
    // A little more than usual is fine.
    let more = offer + &"a=x\r\n".repeat(100);
    assert!(side(9, NO_STUN).rtc.answer(&more).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_vanishes_is_noticed() {
    let [a, mut b] = open().await;
    drop(b.rtc);
    // Until its task has ended it could still confirm what comes next.
    while !matches!(b.news.recv().await, Some(News::Closed(1)) | None) {}
    // `Lane` has to notice: the peer cannot say anything over the channel.
    a.lane.write(&[1; 100], STALL).await;
    timeout(Duration::from_secs(4), a.lane.died()).await.expect("still alive");
    let (place, rest) = a.lane.rest();
    assert_eq!((place, rest.len()), (0, 1));
}

/// Asks for answers and takes none of them.
#[tokio::test(flavor = "multi_thread")]
async fn answers_that_nobody_takes_do_not_fill_the_memory() {
    let (shared, _orders, mut news) = Shared::new();
    let (packets, queue) = mpsc::unbounded_channel();
    for _ in 0..=super::MAX_WAITING {
        packets.send(vec![1, 0, 0]).unwrap();
    }
    let _rtc = Rtc::with_stun(Lane::new(3).0, queue, shared, NO_STUN);
    let end = timeout(Duration::from_secs(5), news.recv()).await.expect("goes on");
    assert!(matches!(end, Some(News::Closed(3))));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_public_address_comes_later_than_the_local_ones() {
    let socket = UdpSocket::bind("0.0.0.0:0").await.unwrap();
    // The loopback address cannot be reached from the sockets, which have other ones.
    let mut own = super::sockets::Sockets::open().await.unwrap().addresses().collect::<Vec<_>>();
    own.retain(std::net::SocketAddr::is_ipv4);
    let server = format!("{}:{}", own[0].ip(), socket.local_addr().unwrap().port());
    tokio::spawn(async move {
        let mut bytes = [0; 512];
        // The first question gets lost.
        socket.recv_from(&mut bytes).await.unwrap();
        loop {
            let (len, from) = socket.recv_from(&mut bytes).await.unwrap();
            // RFC 8489: the kind of the message, its length, a fixed number and a random one.
            assert!(len >= 20 && bytes[..2] == [0, 1] && bytes[4..8] == COOKIE);
            // The address and the port, mixed with the fixed number.
            let mut answer = [&[1, 1, 0, 12], &bytes[4..20], &[0, 32, 0, 8, 0, 1]].concat();
            answer.extend([
                4321_u16.to_be_bytes()[0] ^ COOKIE[0],
                4321_u16.to_be_bytes()[1] ^ COOKIE[1],
            ]);
            answer.extend([203, 0, 113, 7].iter().zip(COOKIE).map(|(a, b)| a ^ b));
            // Someone else answers first, with a wrong address, and it does not count.
            let mut wrong = answer.clone();
            *wrong.last_mut().unwrap() ^= 1;
            let other = UdpSocket::bind("0.0.0.0:0").await.unwrap();
            other.send_to(&wrong, from).await.unwrap();
            socket.send_to(&answer, from).await.unwrap();
        }
    });
    let mut a = side(1, Box::leak(server.into_boxed_str()));
    let begin = std::time::Instant::now();
    let offer = a.rtc.offer().await.unwrap();
    assert!(offer.contains(" typ host") && !offer.contains("203.0.113.7"), "{offer}");
    let News::Candidate(1, json) = next(&mut a).await else { panic!() };
    assert!(begin.elapsed() >= Duration::from_millis(700), "{:?}", begin.elapsed());
    let text = candidate::from_json(&json).unwrap();
    assert!(text.contains(" 203.0.113.7 4321 typ srflx"), "{text}");
    // It says nothing about the address behind the router.
    assert!(!text.contains(&own[0].ip().to_string()), "{text}");
}

#[test]
fn what_the_peer_names_is_checked() {
    let host = |address: &str| format!("candidate:1 1 udp 2113937151 {address} 5000 typ host");
    let is_address = |text: &str| matches!(candidate::read(text), Some(Remote::Address(_)));
    assert!(is_address(&host("192.168.1.7")) && is_address(&host("2001:db8::1")));
    for address in ["127.0.0.1", "::1", "0.0.0.0", "224.0.0.251", "255.255.255.255", "ff02::1"] {
        assert!(!is_address(&host(address)), "{address}");
    }
    let is_name = |text: &str| matches!(candidate::read(text), Some(Remote::Name(_)));
    assert!(is_name(&host("0b8a5e0c-6b0e-4b0e-9d3c-7d3f7a1c2b4e.local")));
    for name in
        ["cafe.local", "printer.local", "0b8a5e0c-6b0e-4b0e-9d3c-7d3f7a1c2b4e.example.com", "x"]
    {
        assert!(!is_name(&host(name)), "{name}");
    }
    let tcp = "candidate:1 1 tcp 1518280447 192.168.1.7 9 typ host tcptype active";
    let relay = "candidate:1 1 udp 41885439 192.0.2.1 9 typ relay raddr 0.0.0.0 rport 0";
    for text in [tcp, relay, "", "candidate:", &"candidate:1 1 udp ".repeat(100)] {
        assert!(candidate::read(text).is_none(), "{text}");
    }
    for json in ["", "[]", "{\"candidate\":7}", "{}"] {
        assert!(candidate::from_json(json).is_none());
    }
}

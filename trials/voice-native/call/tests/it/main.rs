//! Two desktops call each other inside this process, over real sockets. Fake sound only.

use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};

use iroh::{
    Endpoint, EndpointAddr, RelayMode, RelayUrl,
    endpoint::{Connection, presets},
};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tokio::time::sleep;
use voice_call::{Call, State, direct, impair::Impairment, webrtc};
use voice_engine::{
    Audio, Outgoing, Settings,
    testing::{FakeDevices, Log, Record, Signal},
};

const ALPN: &[u8] = b"voice-trial";
const BAD: Impairment = Impairment { loss: 0.05, jitter: Duration::from_millis(40) };
const GOOD: Impairment = Impairment { loss: 0.0, jitter: Duration::ZERO };

/// Hears the other tone. The number in RTP wraps after two seconds.
fn person(tone: f32, other: f32) -> ((Audio, Outgoing), Log) {
    let devices = FakeDevices::new(Signal::Bursts(tone), other);
    let log = devices.log.clone();
    let settings = Settings {
        echo_cancellation: false,
        noise_suppression: false,
        automatic_gain: false,
        first_sequence: 65_450,
        ..Default::default()
    };
    (Audio::start(devices, settings).expect("start"), log)
}

struct Pair {
    a: Call,
    b: Call,
    logs: [Log; 2],
}

async fn over_webrtc(impairment: Impairment) -> Pair {
    let (sound_a, log_a) = person(600.0, 1000.0);
    let (sound_b, log_b) = person(1000.0, 600.0);
    let (offered, offer) = webrtc::offer(impairment).await.expect("offer");
    let (b, answer) = webrtc::answer(&offer, sound_b, impairment).await.expect("answer");
    let a = offered.answered(&answer, sound_a).expect("answered");
    Pair { a, b, logs: [log_a, log_b] }
}

fn over_iroh([a, b]: &[Connection; 2], impairment: Impairment) -> Pair {
    let (sound_a, log_a) = person(600.0, 1000.0);
    let (sound_b, log_b) = person(1000.0, 600.0);
    let a = direct::start(a.clone(), 7, sound_a, impairment);
    let b = direct::start(b.clone(), 7, sound_b, impairment);
    Pair { a, b, logs: [log_a, log_b] }
}

/// Endpoints must live as long as the connection.
struct Net {
    connections: [Connection; 2],
    _ends: [Endpoint; 2],
    _relay: Option<Server>,
}

/// `only_relay`: neither side learns an address of the other, and none has a direct transport.
async fn iroh(only_relay: bool) -> Net {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let relay = Server::spawn(config).await.expect("relay");
    let url: RelayUrl = format!("http://{}", relay.http_addr().unwrap()).parse().unwrap();
    let bind = async || {
        let mut builder = Endpoint::builder(presets::Minimal).alpns(vec![ALPN.to_vec()]);
        if only_relay {
            builder = builder.relay_mode(RelayMode::custom([url.clone()])).clear_ip_transports();
        } else {
            builder = builder.relay_mode(RelayMode::Disabled);
        }
        builder.bind().await.expect("bind")
    };
    let (a, b) = (bind().await, bind().await);
    let address = if only_relay {
        a.online().await;
        b.online().await;
        EndpointAddr::new(b.id()).with_relay_url(url)
    } else {
        b.addr()
    };
    let (to_b, to_a) =
        tokio::join!(async { a.connect(address, ALPN).await.expect("connect") }, async {
            b.accept().await.expect("incoming").await.expect("accept")
        },);
    assert!(to_b.paths().iter().all(|path| path.is_relay() == only_relay));
    Net { connections: [to_b, to_a], _ends: [a, b], _relay: only_relay.then_some(relay) }
}

/// Lets both speak for `seconds` and checks that both hear each burst.
async fn talk(name: &str, started: Instant, pair: &Pair, seconds: u64) {
    assert!(pair.a.reaches(State::Connected).await && pair.b.reaches(State::Connected).await);
    let setup = started.elapsed();
    sleep(Duration::from_secs(seconds)).await;
    let [a, b] = [pair.logs[0].read(), pair.logs[1].read()];
    for (way, sent, heard, call) in [("a to b", &a, &b, &pair.b), ("b to a", &b, &a, &pair.a)] {
        let mut delays = Record::delays(&sent.sent, &heard.heard);
        delays.sort_by(f64::total_cmp);
        let stats = call.audio().stats();
        println!(
            "{name}, {way}: connected in {:.0} ms, {} bursts, delay {:.0} ms (most {:.0}), made up {:.1} %",
            setup.as_secs_f64() * 1000.0,
            delays.len(),
            delays[delays.len() / 2],
            delays[delays.len() - 1],
            100.0 * stats.concealed as f64 / stats.played as f64,
        );
        assert!(delays.len() as u64 + 1 >= seconds, "{delays:?}");
        assert!(delays[delays.len() / 2] < 250.0, "{delays:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn webrtc_between_desktops() {
    let started = Instant::now();
    let pair = over_webrtc(GOOD).await;
    talk("WebRTC", started, &pair, 8).await;

    // Mute, on a real connection.
    pair.a.audio().mute(true);
    sleep(Duration::from_millis(1100)).await;
    pair.logs[1].clear();
    sleep(Duration::from_secs(2)).await;
    assert!(pair.logs[1].read().heard.is_empty(), "a muted person was heard");
    assert_eq!(pair.a.state(), State::Connected);
    pair.a.audio().mute(false);
    sleep(Duration::from_secs(2)).await;
    assert!(!pair.logs[1].read().heard.is_empty(), "silent after mute");

    // End: the other side knows it at once, and both stop to use the devices.
    let Pair { a, b, logs } = pair;
    let ended = Instant::now();
    drop(a);
    tokio::time::timeout(Duration::from_secs(1), b.reaches(State::Ended)).await.expect("end");
    println!("the other side knows the end after {:?}", ended.elapsed());
    drop(b);
    sleep(Duration::from_millis(200)).await;
    let count = logs.each_ref().map(|log| log.read().levels.len());
    sleep(Duration::from_millis(200)).await;
    assert_eq!(count, logs.each_ref().map(|log| log.read().levels.len()));
}

#[tokio::test(flavor = "multi_thread")]
async fn webrtc_with_loss_and_jitter() {
    let started = Instant::now();
    let pair = over_webrtc(BAD).await;
    talk("WebRTC, 5 % loss, 40 ms jitter", started, &pair, 12).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn iroh_direct() {
    let net = iroh(false).await;
    let started = Instant::now();
    let pair = over_iroh(&net.connections, GOOD);
    talk("iroh, direct", started, &pair, 8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn iroh_over_a_relay_only() {
    let net = iroh(true).await;
    let started = Instant::now();
    let pair = over_iroh(&net.connections, GOOD);
    talk("iroh, relay only", started, &pair, 8).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn iroh_with_loss_and_jitter() {
    let net = iroh(false).await;
    let started = Instant::now();
    let pair = over_iroh(&net.connections, BAD);
    talk("iroh, 5 % loss, 40 ms jitter", started, &pair, 12).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_call_does_not_hear_the_first() {
    let net = iroh(false).await;
    let first = over_iroh(&net.connections, GOOD);
    assert!(first.b.reaches(State::Connected).await);
    drop(first);
    let [a, b] = &net.connections;
    let (sound_a, _) = person(600.0, 1000.0);
    let (sound_b, _) = person(1000.0, 600.0);
    let _old = direct::start(a.clone(), 7, sound_a, GOOD);
    let new = direct::start(b.clone(), 8, sound_b, GOOD);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(new.state(), State::Connecting);
}

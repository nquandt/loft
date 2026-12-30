//! The engine on fake devices. `Wire` carries packets between two engines in this process.

use std::time::Duration;

use tokio::time::{Instant, sleep, sleep_until};
use voice_engine::{
    Audio, Outgoing, Packet, Settings,
    testing::{
        FakeDevices, Log, Record, Signal,
        room::{Room, db, fake_voice, kept_db, loudness, run},
    },
};

/// Tones are not speech. The noise suppressor removes them, so it is off where a tone must live.
const PLAIN: Settings = Settings {
    echo_cancellation: false,
    noise_suppression: false,
    automatic_gain: false,
    bitrate: 32_000,
    expected_loss_percent: 10,
    // The numbers in RTP wrap during most tests.
    first_sequence: 65_450,
};

struct Person {
    audio: Audio,
    outgoing: Outgoing,
    log: Log,
}

fn start(devices: FakeDevices) -> Person {
    let log = devices.log.clone();
    let (audio, outgoing) = Audio::start(devices, PLAIN).expect("start");
    Person { audio, outgoing, log }
}

/// Loses and delays packets, always the same ones.
struct Wire {
    loss: f32,
    jitter_ms: u64,
}

impl Wire {
    /// Sends what `from` says to `to` for some time.
    async fn run(&self, from: &mut Person, to: &Person, time: Duration) {
        let mut random = fastrand::Rng::with_seed(5);
        let end = Instant::now() + time;
        let mut waiting: Vec<(Instant, Packet)> = Vec::new();
        loop {
            let due = waiting.iter().map(|(at, _)| *at).min().unwrap_or(end).min(end);
            tokio::select! {
                packet = from.outgoing.next() => {
                    let packet = packet.expect("the engine runs");
                    if random.f32() >= self.loss {
                        let wait = random.u64(0..=self.jitter_ms);
                        waiting.push((Instant::now() + Duration::from_millis(wait), packet));
                    }
                }
                () = sleep_until(due) => {
                    if Instant::now() >= end {
                        return;
                    }
                }
            }
            waiting.retain(|(at, packet)| {
                let wait = *at > Instant::now();
                if !wait {
                    to.audio.receive(packet.clone());
                }
                wait
            });
        }
    }
}

const GOOD: Wire = Wire { loss: 0.0, jitter_ms: 0 };

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

#[tokio::test]
async fn delay_through_two_engines() {
    let mut a = start(FakeDevices::new(Signal::Bursts(1000.0), 1.0));
    let b = start(FakeDevices::new(Signal::Silence, 1000.0));
    GOOD.run(&mut a, &b, Duration::from_secs(8)).await;
    let delays = Record::delays(&a.log.read().sent, &b.log.read().heard);
    println!("delay without a network: {delays:.0?} ms");
    assert!(delays.len() >= 6, "{delays:?}");
    assert!(median(delays) < 120.0);
}

#[tokio::test]
async fn lost_and_late_packets() {
    let mut a = start(FakeDevices::new(Signal::Tone(440.0), 1.0));
    let b = start(FakeDevices::new(Signal::Silence, 440.0));
    let wire = Wire { loss: 0.05, jitter_ms: 40 };
    wire.run(&mut a, &b, Duration::from_secs(3)).await;
    b.log.clear();
    wire.run(&mut a, &b, Duration::from_secs(7)).await;
    let presence = b.log.read().presence();
    println!(
        "5 % loss, 40 ms jitter: tone there {:.1} % of the time, {:?}",
        presence * 100.0,
        b.audio.stats()
    );
    assert!(presence > 0.97, "{presence}");
    assert!(b.audio.stats().concealed > 0, "the wire lost nothing");
}

#[tokio::test]
async fn other_sample_rates() {
    for rates in [(44_100, 44_100), (16_000, 48_000)] {
        let mut a = start(FakeDevices { rates, ..FakeDevices::new(Signal::Tone(440.0), 1.0) });
        let b = start(FakeDevices { rates, ..FakeDevices::new(Signal::Silence, 440.0) });
        GOOD.run(&mut a, &b, Duration::from_secs(1)).await;
        b.log.clear();
        GOOD.run(&mut a, &b, Duration::from_secs(2)).await;
        let presence = b.log.read().presence();
        assert!(presence > 0.98, "{rates:?}: {presence}");
    }
}

#[tokio::test]
async fn mute_and_levels() {
    let mut a = start(FakeDevices::new(Signal::Tone(440.0), 1.0));
    let b = start(FakeDevices::new(Signal::Silence, 440.0));
    GOOD.run(&mut a, &b, Duration::from_secs(1)).await;
    assert!(a.audio.levels().microphone > 0.25 && b.audio.levels().speaker > 0.25);
    a.audio.mute(true);
    GOOD.run(&mut a, &b, Duration::from_millis(500)).await;
    b.log.clear();
    GOOD.run(&mut a, &b, Duration::from_secs(1)).await;
    let loudest = b.log.read().levels.iter().fold(0f32, |a, b| a.max(*b));
    assert!(loudest < 0.001, "{loudest}");
    assert!(a.audio.levels().microphone > 0.25, "the level shows that a muted person speaks");
    a.audio.mute(false);
    GOOD.run(&mut a, &b, Duration::from_millis(500)).await;
    b.log.clear();
    GOOD.run(&mut a, &b, Duration::from_secs(1)).await;
    assert!(b.log.read().presence() > 0.98);
}

#[tokio::test]
async fn a_lost_device_comes_back() {
    let mut a = start(FakeDevices {
        fail_after: Some(Duration::from_secs(1)),
        ..FakeDevices::new(Signal::Tone(440.0), 1.0)
    });
    let b = start(FakeDevices::new(Signal::Silence, 440.0));
    GOOD.run(&mut a, &b, Duration::from_secs(2)).await;
    b.log.clear();
    GOOD.run(&mut a, &b, Duration::from_secs(1)).await;
    assert!(b.log.read().presence() > 0.98);
}

#[tokio::test]
async fn end_closes_the_devices() {
    let Person { audio, log, .. } = start(FakeDevices::new(Signal::Tone(440.0), 440.0));
    sleep(Duration::from_millis(200)).await;
    let started = std::time::Instant::now();
    drop(audio);
    assert!(started.elapsed() < Duration::from_millis(100));
    let count = log.read().levels.len();
    sleep(Duration::from_millis(100)).await;
    assert!(count > 5 && log.read().levels.len() == count);
}

#[test]
fn bad_packets_do_no_harm() {
    let mut core = voice_engine::Core::new(PLAIN).expect("core");
    let mut random = fastrand::Rng::with_seed(3);
    let mut out = [0.0; 480];
    for n in 0..5000u32 {
        let opus = (0..random.usize(0..300)).map(|_| random.u8(..)).collect();
        let packet = Packet { sequence: random.u64(..), timestamp: random.u64(..), opus };
        let now = Duration::from_millis(u64::from(n) * 10);
        core.receive(&packet, now);
        core.play(&mut out, 48_000, now).expect("play");
        assert!(out.iter().all(|sample| sample.is_finite()));
    }
}

#[test]
fn echo_is_removed_and_the_voice_stays() {
    const RATE: usize = 48_000;
    let mut far = fake_voice(16, 120.0, 1);
    let mut voice = fake_voice(16, 190.0, 2);
    // Only the other person, then both, then only the local voice.
    far[12 * RATE..].fill(0.0);
    voice[..8 * RATE].fill(0.0);
    let on = Settings::default();
    let off = Settings { echo_cancellation: false, ..on };
    let removed = |settings| {
        let result = run(settings, Room::default(), &far, &voice).expect("run");
        (db(loudness(&result.echo, 3.0, 8.0) / loudness(&result.sent, 3.0, 8.0)), result)
    };
    let (without, _) = removed(off);
    let (with, result) = removed(on);
    let alone = run(on, Room::default(), &vec![0.0; far.len()], &voice).expect("run");
    let both = kept_db(&alone.sent, &result.sent, 8.5, 12.0);
    println!(
        "echo removed: {without:.0} dB without, {with:.0} dB with. Voice while both speak: {both:.0} dB"
    );
    assert!(with - without > 20.0);
    assert!(both > -10.0);
}

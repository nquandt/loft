//! Two sides in one program, with real libWebRTC and pretended microphones. What one says
//! reaches the other as it would through the client.

use std::{
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use loft_call::{
    Action, Calls, Heard, Options, Phase, Say, State,
    testing::{Ear, FakeDevices},
};
use loft_net::CallSignal;

const ANN: [u8; 32] = [1; 32];
const BEN: [u8; 32] = [2; 32];

struct Side {
    calls: Arc<Calls>,
    state: Arc<Mutex<Option<State>>>,
    said: Arc<Mutex<Vec<Say>>>,
    ear: Ear,
}

impl Side {
    fn act(&self, action: Action) {
        self.calls.act(action);
    }

    fn state(&self) -> Option<State> {
        self.state.lock().unwrap().clone()
    }

    fn phase(&self) -> Option<Phase> {
        self.state().map(|state| state.phase)
    }

    fn talks(&self) -> bool {
        self.phase() == Some(Phase::Talking)
    }

    fn ended(&self, why: &str) -> bool {
        self.phase() == Some(Phase::Ended(why.into()))
    }

    fn hears(&self) -> bool {
        self.ear.level() > 0.05
    }

    fn frames(&self) -> usize {
        self.said.lock().unwrap().iter().filter(|it| matches!(it, Say::Voice(_))).count()
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "waited too long: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// `peer` is the name of this side at the other one.
fn side(
    options: Options,
    ear: Ear,
    peer: [u8; 32],
    other: Arc<OnceLock<std::sync::Weak<Calls>>>,
) -> Side {
    let (state, said) = (Arc::default(), Arc::<Mutex<Vec<Say>>>::default());
    let (shown, heard): (Arc<Mutex<Option<State>>>, _) = (Arc::clone(&state), said.clone());
    let calls = Calls::start(
        options,
        move |say| {
            heard.lock().unwrap().push(say.clone());
            let Some(other) = other.get().and_then(|other| other.upgrade()) else { return };
            other.hear(match say {
                Say::Ring { call, .. } => Heard::Rings { peer, call },
                Say::Signal { call, signal } => Heard::Signal { call, signal },
                Say::Voice(frame) => Heard::Voice(frame),
            });
        },
        move |state| *shown.lock().unwrap() = state,
        |_| {},
    )
    .unwrap();
    Side { calls: Arc::new(calls), state, said, ear }
}

fn options(devices: &FakeDevices, relay_only: bool) -> Options {
    let devices = devices.clone();
    Options {
        devices: Box::new(move || Box::new(devices.clone())),
        real: false,
        stun: vec![],
        relay_only,
    }
}

fn pair_with(ann: FakeDevices, ben: FakeDevices, relay_only: bool) -> (Side, Side) {
    let (to_ann, to_ben) = (Arc::new(OnceLock::new()), Arc::new(OnceLock::new()));
    let a = side(options(&ann, relay_only), ann.ear.clone(), ANN, to_ben.clone());
    let b = side(options(&ben, relay_only), ben.ear.clone(), BEN, to_ann.clone());
    to_ann.set(Arc::downgrade(&a.calls)).unwrap();
    to_ben.set(Arc::downgrade(&b.calls)).unwrap();
    (a, b)
}

fn pair(relay_only: bool) -> (Side, Side) {
    pair_with(FakeDevices::new(600.0, 1000.0), FakeDevices::new(1000.0, 600.0), relay_only)
}

fn talk(a: &Side, b: &Side) {
    a.act(Action::Start(BEN));
    until("ringing", || b.phase() == Some(Phase::Ringing));
    assert_eq!(b.state().unwrap().peer, ANN);
    assert_eq!(a.phase(), Some(Phase::Calling));
    b.act(Action::Answer);
    until("talking", || a.talks() && b.talks());
    until("voices", || a.hears());
    until("voices", || b.hears());
}

#[test]
fn two_people_talk_directly_and_hang_up() {
    let (a, b) = pair(false);
    // Each call starts libWebRTC again.
    for _ in 0..2 {
        talk(&a, &b);
        until("direct", || [&a, &b].map(|it| it.state().unwrap().direct) == [Some(true); 2]);
        assert_eq!(a.frames() + b.frames(), 0, "nothing goes over the relay");
        a.act(Action::HangUp);
        until("the end", || a.state().is_none() && b.ended("hung up"));
        until("silence", || !b.hears());
    }
    until("the reason disappears", || b.state().is_none());
}

#[test]
fn without_a_direct_path_the_voice_takes_the_relay() {
    let (a, b) = pair(true);
    a.act(Action::Numbers(true));
    talk(&a, &b);
    assert_eq!(a.state().unwrap().direct, Some(false));
    let numbers = || a.state().and_then(|it| it.numbers).unwrap_or_default();
    until("numbers", || numbers().trip.is_some() && numbers().delay.is_some());
    // It is still there after a while.
    thread::sleep(Duration::from_secs(1));
    until("voices", || a.hears());
    b.act(Action::HangUp);
    until("the end", || a.ended("hung up"));
}

#[test]
fn the_numbers_of_a_direct_call() {
    let (a, b) = pair(false);
    talk(&a, &b);
    assert_eq!(a.state().unwrap().numbers, None, "only if someone wants them");
    a.act(Action::Numbers(true));
    let numbers = || a.state().and_then(|it| it.numbers).unwrap_or_default();
    until("numbers", || numbers().trip.is_some() && numbers().delay.is_some());
    let numbers = numbers();
    assert!(numbers.delay.unwrap() < 500.0, "{numbers:?}");
}

#[test]
fn both_call_at_the_same_moment() {
    for _ in 0..3 {
        let (a, b) = pair(false);
        a.act(Action::Start(BEN));
        b.act(Action::Start(ANN));
        until("one call", || a.talks() && b.talks());
        until("voices", || a.hears());
        until("voices", || b.hears());
    }
}

#[test]
fn a_muted_side_is_silent_and_says_so() {
    let (a, b) = pair(false);
    talk(&a, &b);
    a.act(Action::Mute(true));
    until("the word", || b.state().unwrap().they_are_muted);
    // What was said before is still on its way. A gap in the tone is no sign that it has arrived.
    thread::sleep(Duration::from_secs(1));
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        assert!(!b.hears());
        thread::sleep(Duration::from_millis(5));
    }
    assert!(b.talks() && b.state().unwrap().direct == Some(true), "silence is not a lost path");
    a.act(Action::Mute(false));
    until("the voice", || b.hears());
}

#[test]
fn decline_and_give_up() {
    let (a, b) = pair(false);
    a.act(Action::Start(BEN));
    until("ringing", || b.phase() == Some(Phase::Ringing));
    b.act(Action::HangUp);
    until("the answer", || a.ended("declined") && b.state().is_none());

    a.act(Action::Start(BEN));
    until("ringing", || b.phase() == Some(Phase::Ringing));
    a.act(Action::HangUp);
    until("the end", || b.ended("missed") && a.state().is_none());
}

#[test]
fn a_third_person_hears_that_this_one_talks() {
    let (a, b) = pair(false);
    talk(&a, &b);
    let call = [9; 16];
    a.calls.hear(Heard::Rings { peer: [3; 32], call });
    until("busy", || {
        a.said.lock().unwrap().iter().any(|it| {
            matches!(it, Say::Signal { call: id, signal: CallSignal::End(why) }
                if *id == call && why == "busy")
        })
    });
    assert!(a.talks());
}

#[test]
fn no_microphone_ends_the_call_with_a_reason() {
    let deaf = FakeDevices { missing: true, ..FakeDevices::new(600.0, 1000.0) };
    let (a, b) = pair_with(deaf, FakeDevices::new(1000.0, 600.0), false);
    a.act(Action::Start(BEN));
    until("the reason", || a.ended("no microphone"));
    assert_eq!(b.state(), None, "it never rang");
    b.act(Action::Start(ANN));
    until("ringing", || a.phase() == Some(Phase::Ringing));
    a.act(Action::Answer);
    until("the reason", || a.ended("no microphone") && b.ended("no microphone"));
}

#[test]
fn other_sample_rates_and_a_headset_that_goes_away() {
    let headset = FakeDevices {
        rates: (16_000, 44_100),
        fails_after: Some(Duration::from_secs(3)),
        ..FakeDevices::new(600.0, 1000.0)
    };
    let (a, b) = pair_with(headset, FakeDevices::new(1000.0, 600.0), false);
    talk(&a, &b);
    until("the pause", || a.state().unwrap().paused);
    until("the word", || b.state().unwrap().they_are_muted);
    until("it comes back", || !a.state().unwrap().paused);
    until("voices", || a.hears());
    until("voices", || b.hears());
}

#[test]
fn a_program_that_ends_says_goodbye() {
    let (a, b) = pair(false);
    talk(&a, &b);
    drop(a.calls);
    until("the end", || b.ended("hung up"));
}

/// All rights are reserved in loft, so nothing with the LGPL may be inside. See `no_ffmpeg.rs`.
#[test]
fn neither_ffmpeg_nor_openh264_is_in_the_program() {
    let (a, b) = pair(false);
    talk(&a, &b);
    let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let find = |word: &[u8]| {
        let at = program.windows(word.len()).position(|it| it == word)?;
        let around = &program[at.saturating_sub(120)..(at + 120).min(program.len())];
        Some(String::from_utf8_lossy(around).replace('\0', "|"))
    };
    assert!(find(b"libvpx").is_some(), "it searches in the right file");
    // Backwards, so that the test does not find itself.
    for word in ["cvaL", "cedocvabil", "]462HnepO["] {
        let word: String = word.chars().rev().collect();
        assert_eq!(find(word.as_bytes()), None, "{word}");
    }
}

#[test]
fn both_agree_on_a_line_for_pictures_in_formats_that_they_can_show() {
    let (ann, ben) = pair(false);
    talk(&ann, &ben);
    let with_pictures = |side: &Side| {
        side.said.lock().unwrap().iter().find_map(|it| match it {
            Say::Signal { signal: CallSignal::Offer(sdp) | CallSignal::Answer(sdp), .. } => {
                sdp.split_once("m=video ").map(|(_, video)| video.to_lowercase())
            }
            _ => None,
        })
    };
    until("both have said it", || with_pictures(&ann).is_some() && with_pictures(&ben).is_some());
    for video in [with_pictures(&ann).unwrap(), with_pictures(&ben).unwrap()] {
        assert!(!video.starts_with("0 "), "not refused: {video}");
        assert!(video.contains("a=sendrecv"), "{video}");
        assert!(video.contains(" vp8/") && video.contains(" av1/"), "{video}");
        let system = video.contains(" h264/") || video.contains(" h265/");
        assert_eq!(system, cfg!(target_os = "macos"), "{video}");
    }
    until("the voice goes on", || ann.hears() && ben.hears());
}

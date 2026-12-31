//! The sound of a call: microphone, libWebRTC's echo canceller, and two ways out. While there is a
//! direct path the samples go to libWebRTC, otherwise as Opus frames to the relay.

use std::{
    collections::VecDeque,
    f32::consts::TAU,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use futures_util::StreamExt;
use libwebrtc::{
    audio_frame::AudioFrame,
    audio_source::native::NativeAudioSource,
    audio_stream::native::NativeAudioStream,
    audio_track::RtcAudioTrack,
    native::apm::AudioProcessingModule,
    peer_connection_factory::{PeerConnectionFactory, native::PeerConnectionFactoryExt},
};
use voice_engine::{Core, Packet, Settings};

use crate::now_ms;

pub const RATE: u32 = 48_000;
/// 10 ms, the step of everything in libWebRTC.
pub const STEP: usize = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Devices {
    /// Test tones. Nothing is opened.
    Fake,
    /// The same with the two tones changed over: it takes the place of a page.
    FakePage,
    /// The real microphone and speaker, opened by this program.
    Card,
    /// The real microphone and speaker, opened by libWebRTC. No relay in this mode: libWebRTC
    /// gives no samples of its own microphone.
    WebRtc,
}

#[derive(Clone)]
pub struct Sound {
    shared: Arc<Shared>,
    devices: Devices,
    processing: bool,
}

type OnPacket = Box<dyn Fn(Vec<u8>) + Send>;

#[derive(Default)]
struct Shared {
    running: AtomicBool,
    muted: AtomicBool,
    hears_relay: AtomicBool,
    sends_relay: AtomicBool,
    from_peer: Mutex<VecDeque<i16>>,
    relayed: Mutex<Vec<Packet>>,
    packet: Mutex<Option<OnPacket>>,
    log: Mutex<Log>,
    /// It holds the track of the other side, and after the end of a call nothing wakes it.
    ear: Mutex<Option<tokio::task::AbortHandle>>,
}

/// What the fake devices saw, in milliseconds since 1970.
#[derive(Clone, Default)]
pub struct Log {
    pub sent: Vec<f64>,
    pub heard: Vec<f64>,
    /// The loudest sample of each second, any sound.
    pub peaks: Vec<f32>,
    pub steps: u64,
}

/// The tone that the fake microphone makes, and the one that the page makes.
const MINE: f32 = 600.0;
const THEIRS: f32 = 1000.0;

impl Sound {
    pub fn new(devices: Devices, processing: bool) -> Self {
        Self { shared: Arc::default(), devices, processing }
    }

    pub fn on_packet(&self, send: impl Fn(Vec<u8>) + Send + 'static) {
        *self.shared.packet.lock().expect("poisoned") = Some(Box::new(send));
    }

    pub fn log(&self) -> Log {
        self.shared.log.lock().expect("poisoned").clone()
    }

    /// Opens the devices, and gives the track with the voice.
    pub fn start(&self, factory: &PeerConnectionFactory) -> Result<RtcAudioTrack> {
        if self.devices == Devices::WebRtc {
            // libWebRTC then cancels the echo, lowers noise and sets the level by itself.
            factory.set_adm_recording_enabled(true);
            factory.set_adm_playout_enabled(true);
            if !factory.acquire_platform_adm() {
                bail!("libWebRTC cannot open the microphone or the speaker");
            }
            return Ok(factory.create_device_audio_track("voice"));
        }
        let shared = self.shared.clone();
        for switch in [&shared.muted, &shared.hears_relay, &shared.sends_relay] {
            switch.store(false, Relaxed);
        }
        *shared.log.lock().expect("poisoned") = Log::default();
        shared.running.store(true, Relaxed);
        // Processing here would do nothing: libWebRTC processes only its own microphone.
        let source = NativeAudioSource::new(Default::default(), RATE, 1, 0);
        let track = factory.create_audio_track("voice", source.clone());
        let (devices, processing) = (self.devices, self.processing);
        thread::Builder::new().name("sound".into()).spawn(move || {
            if let Err(error) = run(&shared, &source, devices, processing) {
                eprintln!("sound: {error:#}");
            }
        })?;
        Ok(track)
    }

    pub fn stop(&self) {
        self.shared.running.store(false, Relaxed);
        if let Some(ear) = self.shared.ear.lock().expect("poisoned").take() {
            ear.abort();
        }
    }

    pub fn mute(&self, on: bool) {
        self.shared.muted.store(on, Relaxed);
    }

    pub fn route(&self, hears_relay: bool, sends_relay: bool) {
        self.shared.hears_relay.store(hears_relay, Relaxed);
        self.shared.sends_relay.store(sends_relay, Relaxed);
    }

    /// The voice of the other side, over WebRTC.
    pub fn hear(&self, track: RtcAudioTrack) {
        if self.devices == Devices::WebRtc {
            return;
        }
        let shared = self.shared.clone();
        let ear = tokio::spawn(async move {
            let mut stream = NativeAudioStream::new(track, RATE as i32, 1);
            while let Some(frame) = stream.next().await {
                let mut waiting = shared.from_peer.lock().expect("poisoned");
                waiting.extend(frame.data.iter());
                // Two clocks, so this grows or runs dry slowly.
                while waiting.len() > 6 * STEP {
                    waiting.drain(..STEP);
                }
            }
        });
        *self.shared.ear.lock().expect("poisoned") = Some(ear.abort_handle());
    }

    pub fn relayed(&self, number: u32, opus: &[u8]) {
        self.shared.relayed.lock().expect("poisoned").push(Packet {
            sequence: number.into(),
            timestamp: u64::from(number) * 960,
            opus: opus.to_vec(),
        });
    }
}

fn run(
    shared: &Shared,
    source: &NativeAudioSource,
    devices: Devices,
    processing: bool,
) -> Result<()> {
    let mut ends = match devices {
        Devices::Fake => Ends::Fake(Fake::new(MINE, THEIRS)),
        Devices::FakePage => Ends::Fake(Fake::new(THEIRS, MINE)),
        Devices::Card => Ends::Card(Card::open()?),
        Devices::WebRtc => unreachable!("it opens them itself"),
    };
    // Echo canceller, gain, high-pass filter, noise suppression.
    let mut clean = processing.then(|| AudioProcessingModule::new(true, true, true, true));
    let plain = Settings {
        echo_cancellation: false,
        noise_suppression: false,
        automatic_gain: false,
        bitrate: 24_000,
        ..Default::default()
    };
    let mut opus = Core::new(plain)?;
    let start = Instant::now();
    let mut playing = false;
    for step in 1u32.. {
        thread::sleep((Duration::from_millis(10) * step).saturating_sub(start.elapsed()));
        if !shared.running.load(Relaxed) {
            break;
        }
        let time = start.elapsed();
        for packet in shared.relayed.lock().expect("poisoned").drain(..) {
            opus.receive(&packet, time);
        }
        let mut speaker = [0i16; STEP];
        if shared.hears_relay.load(Relaxed) {
            let mut sound = [0.0; STEP];
            opus.play(&mut sound, RATE, time)?;
            speaker = sound.map(|it| (it * 32768.0) as i16);
            shared.from_peer.lock().expect("poisoned").clear();
        } else {
            let mut waiting = shared.from_peer.lock().expect("poisoned");
            // 20 ms ahead, because the two threads do not wake up at the same moment.
            playing = waiting.len() >= if playing { STEP } else { 2 * STEP };
            if playing {
                speaker.iter_mut().zip(waiting.drain(..STEP)).for_each(|(to, it)| *to = it);
            }
        }
        if let Some(clean) = &mut clean {
            // It also removes what is about to be played, so it sees that first.
            clean.process_reverse_stream(&mut speaker, RATE as i32, 1)?;
        }
        ends.play(&speaker, &shared.log);
        let mut voice = ends.record(&shared.log);
        if let Some(clean) = &mut clean {
            clean.set_stream_delay_ms(ends.delay_ms())?;
            clean.process_stream(&mut voice, RATE as i32, 1)?;
        }
        if shared.muted.load(Relaxed) {
            voice.fill(0);
        }
        let frame = AudioFrame {
            data: voice.as_slice().into(),
            sample_rate: RATE,
            num_channels: 1,
            samples_per_channel: STEP as u32,
        };
        // Without a queue it is done at once.
        futures_util::FutureExt::now_or_never(source.capture_frame(&frame))
            .context("the voice waits")??;
        let sound = voice.map(|it| f32::from(it) / 32768.0);
        if let Some(packet) =
            opus.capture(&sound, RATE)?.filter(|_| shared.sends_relay.load(Relaxed))
            && let Some(send) = &*shared.packet.lock().expect("poisoned")
        {
            send(packet.opus);
        }
        shared.log.lock().expect("poisoned").steps += 1;
    }
    Ok(())
}

enum Ends {
    Fake(Fake),
    Card(Card),
}

impl Ends {
    fn play(&mut self, sound: &[i16; STEP], log: &Mutex<Log>) {
        match self {
            Self::Fake(it) => it.play(sound, &mut log.lock().expect("poisoned")),
            Self::Card(it) => it.speaker.lock().expect("poisoned").extend(sound),
        }
    }

    fn record(&mut self, log: &Mutex<Log>) -> [i16; STEP] {
        match self {
            Self::Fake(it) => it.record(&mut log.lock().expect("poisoned")),
            Self::Card(it) => it.record(),
        }
    }

    /// From here to the speaker, and from the microphone to here. The canceller finds the rest.
    fn delay_ms(&self) -> i32 {
        match self {
            Self::Fake(_) => 0,
            Self::Card(it) => (it.speaker.lock().expect("poisoned").len() / 48) as i32 + 20,
        }
    }
}

/// A burst of 100 ms each second, and an ear for the bursts of the other side.
struct Fake {
    makes: f32,
    hears: f32,
    position: u32,
    quiet: u32,
    peak: f32,
}

impl Fake {
    fn new(makes: f32, hears: f32) -> Self {
        Self { makes, hears, position: 0, quiet: 0, peak: 0.0 }
    }

    fn record(&mut self, log: &mut Log) -> [i16; STEP] {
        let at = self.position % RATE;
        if at == 0 {
            log.sent.push(now_ms());
            log.peaks.push(std::mem::take(&mut self.peak));
        }
        self.position = (self.position + STEP as u32) % (RATE * 60);
        if at >= RATE / 10 {
            return [0; STEP];
        }
        std::array::from_fn(|n| {
            let phase = (at as f32 + n as f32) * self.makes / RATE as f32;
            (0.3 * (phase.fract() * TAU).sin() * 32767.0) as i16
        })
    }

    fn play(&mut self, sound: &[i16; STEP], log: &mut Log) {
        let peak = sound.iter().map(|it| it.unsigned_abs()).max().unwrap_or(0);
        self.peak = self.peak.max(f32::from(peak) / 32768.0);
        let loud = level(sound, self.hears) > 0.05;
        if loud && self.quiet > 30 {
            log.heard.push(now_ms());
        }
        self.quiet = if loud { 0 } else { self.quiet + 1 };
    }
}

/// The amplitude of one tone.
pub fn level(sound: &[i16], hz: f32) -> f32 {
    let step = TAU * hz / RATE as f32;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in sound.iter().enumerate() {
        let sample = f32::from(*sample) / 32768.0;
        re += sample * (step * n as f32).cos();
        im += sample * (step * n as f32).sin();
    }
    2.0 * f32::hypot(re, im) / sound.len() as f32
}

/// The default devices of the system, at 48 kHz. NOT RUN YET: tests open no real device.
struct Card {
    microphone: Arc<Mutex<VecDeque<i16>>>,
    speaker: Arc<Mutex<VecDeque<i16>>>,
    _streams: (cpal::Stream, cpal::Stream),
}

impl Card {
    fn open() -> Result<Self> {
        let host = cpal::default_host();
        let input = host.default_input_device().context("no microphone")?;
        let output = host.default_output_device().context("no speaker")?;
        let config = |config: cpal::SupportedStreamConfig| cpal::StreamConfig {
            channels: config.channels(),
            sample_rate: RATE,
            buffer_size: cpal::BufferSize::Default,
        };
        let (microphone, speaker) = <(Arc<Mutex<VecDeque<i16>>>, Arc<Mutex<_>>)>::default();
        let keep = |waiting: &mut VecDeque<i16>| {
            let extra = waiting.len().saturating_sub(8 * STEP);
            waiting.drain(..extra);
        };

        let format = config(input.default_input_config().context("microphone")?);
        let (channels, to) = (usize::from(format.channels), microphone.clone());
        let record = input.build_input_stream(
            format,
            move |data: &[f32], _: &_| {
                let mut to = to.lock().expect("poisoned");
                to.extend(data.iter().step_by(channels).map(|it| (it * 32767.0) as i16));
                keep(&mut to);
            },
            |error| eprintln!("microphone: {error}"),
            None,
        )?;
        let format = config(output.default_output_config().context("speaker")?);
        let (channels, from) = (usize::from(format.channels), speaker.clone());
        let play = output.build_output_stream(
            format,
            move |data: &mut [f32], _: &_| {
                let mut from: std::sync::MutexGuard<'_, VecDeque<i16>> =
                    from.lock().expect("poisoned");
                keep(&mut from);
                for frame in data.chunks_exact_mut(channels) {
                    frame.fill(f32::from(from.pop_front().unwrap_or(0)) / 32768.0);
                }
            },
            |error| eprintln!("speaker: {error}"),
            None,
        )?;
        play.play()?;
        record.play()?;
        Ok(Self { microphone, speaker, _streams: (record, play) })
    }

    fn record(&mut self) -> [i16; STEP] {
        let mut from = self.microphone.lock().expect("poisoned");
        std::array::from_fn(|_| from.pop_front().unwrap_or(0))
    }
}

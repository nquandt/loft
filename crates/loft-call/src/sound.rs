//! The sound of a call, on a thread between the devices and the two ways out: libWebRTC while
//! there is a direct path, and Opus frames over the relay while there is none.

mod bell;
mod card;
mod core;
mod devices;
#[cfg(feature = "testing")]
pub mod testing;

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use futures_util::{FutureExt, StreamExt};
use libwebrtc::{
    audio_frame::AudioFrame, audio_source::native::NativeAudioSource,
    audio_stream::native::NativeAudioStream, audio_track::RtcAudioTrack,
};

pub(crate) use bell::Bell;
pub use card::SoundCard;
use core::{Core, RATE, STEP};
pub use devices::{Devices, Ends, Microphone, Speaker, Stream};
use devices::{Side, Wake};

/// How long to wait before lost devices are opened again.
const REOPEN: Duration = Duration::from_millis(500);

/// Takes each Opus frame for the relay.
pub(crate) type OnFrame = Box<dyn FnMut(Vec<u8>) + Send>;

/// Dropping it closes the devices.
pub(crate) struct Voice {
    shared: Arc<Shared>,
    frames: mpsc::Sender<(u32, Vec<u8>, Duration)>,
    source: NativeAudioSource,
    started: Instant,
    thread: Option<JoinHandle<()>>,
    /// It holds the other side's track, and nothing wakes it after the call.
    ear: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    end: AtomicBool,
    /// The thread cannot go on.
    broken: AtomicBool,
    /// The devices are gone, and it tries to open them again.
    lost: AtomicBool,
    muted: AtomicBool,
    hears_relay: AtomicBool,
    sends_relay: AtomicBool,
    buffered_ms: AtomicU32,
    concealed: AtomicU64,
    far: Mutex<Far>,
}

impl Voice {
    /// Opens the devices. This blocks until they run, which can take a second.
    pub fn open(devices: Box<dyn Devices>, on_frame: OnFrame) -> Result<Self> {
        let core = Core::new()?;
        let shared = Arc::new(Shared::default());
        let (frames, from_relay) = mpsc::channel();
        let (say, opened) = mpsc::sync_channel(1);
        let started = Instant::now();
        // These options do nothing for a source of our own.
        let source = NativeAudioSource::new(Default::default(), RATE, 1, 0);
        let mut worker = Worker {
            core,
            devices,
            shared: shared.clone(),
            from_relay,
            on_frame,
            source: source.clone(),
            started,
            step: Vec::new(),
        };
        let thread =
            thread::Builder::new().name("voice".into()).spawn(move || match worker.open() {
                Ok(open) => {
                    say.send(Ok(())).ok();
                    worker.run(open);
                }
                Err(error) => {
                    say.send(Err(error)).ok();
                }
            })?;
        opened.recv().map_err(|_| anyhow!("the sound thread stopped"))??;
        Ok(Self { shared, frames, source, started, thread: Some(thread), ear: None })
    }

    /// What libWebRTC sends.
    pub fn source(&self) -> NativeAudioSource {
        self.source.clone()
    }

    pub fn mute(&self, on: bool) {
        self.shared.muted.store(on, Relaxed);
    }

    /// Which way the voices travel now. Both can be on both ways for a moment.
    pub fn route(&self, hears_relay: bool, sends_relay: bool) {
        self.shared.hears_relay.store(hears_relay, Relaxed);
        self.shared.sends_relay.store(sends_relay, Relaxed);
    }

    /// An Opus frame from the relay.
    pub fn relayed(&self, number: u32, opus: &[u8]) {
        self.frames.send((number, opus.to_vec(), self.started.elapsed())).ok();
    }

    /// The voice of the other side over WebRTC. Runs on tokio.
    pub fn hear(&mut self, track: RtcAudioTrack) {
        self.deaf();
        let shared = self.shared.clone();
        self.ear = Some(tokio::spawn(async move {
            let mut stream = NativeAudioStream::new(track, RATE as i32, 1);
            while let Some(frame) = stream.next().await {
                shared.far.lock().expect("poisoned").put(&frame.data);
            }
        }));
    }

    fn deaf(&mut self) {
        if let Some(ear) = self.ear.take() {
            ear.abort();
        }
    }

    /// The microphone gives nothing, such as while a headset changes.
    pub fn is_lost(&self) -> bool {
        self.shared.lost.load(Relaxed)
    }

    pub fn is_broken(&self) -> bool {
        self.shared.broken.load(Relaxed)
    }

    /// How long sound of the relay waits here.
    pub fn buffered_ms(&self) -> u32 {
        self.shared.buffered_ms.load(Relaxed)
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.deaf();
        self.shared.end.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            // Not joined: closing a device can take a while, and nobody waits for it.
            thread.thread().unpark();
        }
    }
}

/// Sound from libWebRTC on its way to the speaker. Both have clocks of their own, so it slowly
/// fills up or runs dry.
#[derive(Default)]
struct Far {
    waiting: VecDeque<i16>,
    playing: bool,
}

impl Far {
    /// Kept before playing starts: the two threads do not wake up at the same moment.
    const START: usize = 2 * STEP;
    /// More than this is only delay.
    const MOST: usize = 5 * STEP;

    fn put(&mut self, sound: &[i16]) {
        self.waiting.extend(sound);
        let much = self.waiting.len().saturating_sub(4 * Self::MOST);
        self.waiting.drain(..much);
    }

    fn take(&mut self) -> [f32; STEP] {
        self.playing = self.waiting.len() >= if self.playing { STEP } else { Self::START };
        if !self.playing {
            return [0.0; STEP];
        }
        let mut sound = self.step();
        if self.waiting.len() >= Self::MOST {
            // One step fades into the next, so nobody hears a click.
            let next = self.step();
            for (n, (to, from)) in sound.iter_mut().zip(next).enumerate() {
                let share = n as f32 / STEP as f32;
                *to = *to * (1.0 - share) + from * share;
            }
        }
        sound
    }

    fn step(&mut self) -> [f32; STEP] {
        let mut waiting = self.waiting.drain(..STEP);
        [(); STEP].map(|()| f32::from(waiting.next().unwrap_or(0)) / 32768.0)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

struct Worker {
    core: Core,
    devices: Box<dyn Devices>,
    shared: Arc<Shared>,
    from_relay: mpsc::Receiver<(u32, Vec<u8>, Duration)>,
    on_frame: OnFrame,
    source: NativeAudioSource,
    started: Instant,
    /// 10 ms of samples at the rate of a device. Kept to save allocations.
    step: Vec<f32>,
}

struct Open {
    microphone: Side<rtrb::Consumer<f32>>,
    speaker: Side<rtrb::Producer<f32>>,
    lost: Arc<AtomicBool>,
    _stream: Stream,
}

impl Worker {
    fn open(&mut self) -> Result<Open> {
        let lost = Arc::new(AtomicBool::new(false));
        let (mut microphone, mut speaker) = (None, None);
        let stream = self.devices.open(Ends {
            wake: Wake { thread: thread::current(), lost: lost.clone() },
            microphone: &mut microphone,
            speaker: &mut speaker,
        })?;
        Ok(Open {
            microphone: microphone.context("no microphone")?,
            speaker: speaker.context("no speaker")?,
            lost,
            _stream: stream,
        })
    }

    fn run(&mut self, mut open: Open) {
        while !self.shared.end.load(Relaxed) {
            if open.lost.load(Relaxed) {
                log::warn!("the microphone or the speaker is gone");
                self.shared.lost.store(true, Relaxed);
                drop(open);
                open = loop {
                    thread::park_timeout(REOPEN);
                    if self.shared.end.load(Relaxed) {
                        return;
                    }
                    match self.open() {
                        Ok(open) => break open,
                        Err(error) => log::warn!("no sound device: {error:#}"),
                    }
                };
                self.shared.lost.store(false, Relaxed);
            }
            if let Err(error) = self.step(&mut open) {
                log::error!("the sound stopped: {error:#}");
                self.shared.broken.store(true, Relaxed);
                return;
            }
            // The devices wake this thread. The time is for devices that are gone without a word.
            thread::park_timeout(Duration::from_millis(20));
        }
    }

    /// Does all work that is ready. The speaker comes first: the echo canceller must know what
    /// is played before it comes back through the microphone.
    fn step(&mut self, open: &mut Open) -> Result<()> {
        let shared = &self.shared;
        while let Ok((number, opus, at)) = self.from_relay.try_recv() {
            self.core.receive(number, &opus, at);
        }

        let Side { queue, rate, burst } = &mut open.speaker;
        let len = *rate as usize / 100;
        self.step.resize(len, 0.0);
        // Enough for one callback of the device, and 10 ms for the way through this thread.
        let wanted = burst.load(Relaxed) + len;
        while queue.buffer().capacity() - queue.slots() < wanted && queue.slots() >= len {
            let sound = if shared.hears_relay.load(Relaxed) {
                shared.far.lock().expect("poisoned").clear();
                self.core.relayed(self.started.elapsed())
            } else {
                shared.far.lock().expect("poisoned").take()
            };
            self.core.play(&sound, &mut self.step, *rate)?;
            for sample in &self.step {
                queue.push(*sample).ok();
            }
        }

        let Side { queue, rate, .. } = &mut open.microphone;
        let len = *rate as usize / 100;
        self.step.resize(len, 0.0);
        while queue.slots() >= len {
            self.step.fill_with(|| queue.pop().unwrap_or(0.0));
            let mut voice = self.core.clean(&self.step, *rate)?;
            // Silence still goes out, so the connection stays alive.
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
            self.source.capture_frame(&frame).now_or_never().context("the voice waits")??;
            if !shared.sends_relay.load(Relaxed) {
                self.core.forget();
            } else if let Some(opus) = self.core.encode(&voice)? {
                (self.on_frame)(opus);
            }
        }
        let (buffered, concealed) = self.core.statistics();
        shared.buffered_ms.store(buffered, Relaxed);
        shared.concealed.store(concealed, Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_waits_a_little_then_plays_in_order() {
        let mut far = Far::default();
        far.put(&[1000; STEP]);
        assert_eq!(far.take(), [0.0; STEP], "one step is not enough to start");
        far.put(&[2000; STEP]);
        assert_eq!(far.take()[0], 1000.0 / 32768.0);
        assert_eq!(far.take()[0], 2000.0 / 32768.0);
        assert_eq!(far.take(), [0.0; STEP]);
    }

    #[test]
    fn a_speaker_that_is_too_slow_adds_no_delay() {
        let mut far = Far::default();
        // The speaker's clock loses one step in ten.
        for n in 0..2000 {
            far.put(&[500; STEP]);
            if n % 10 != 0 {
                let sound = far.take();
                assert!(n < 2 || sound.iter().all(|it| (it - 500.0 / 32768.0).abs() < 1e-6));
            }
            assert!(far.waiting.len() <= Far::MOST + 2 * STEP, "{}", far.waiting.len());
        }
    }
}

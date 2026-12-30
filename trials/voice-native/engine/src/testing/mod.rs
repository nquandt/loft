//! Devices that open nothing: a test signal instead of a microphone, a detector instead of a
//! speaker. They keep the time of a real sound card. And a simulated room, in [`room`].

pub mod room;

use std::{
    f32::consts::TAU,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;

use crate::{
    Stream,
    devices::{Devices, Ends},
};

#[derive(Clone, Copy, Debug)]
pub enum Signal {
    Silence,
    Tone(f32),
    /// 100 ms of a tone at the start of every second.
    Bursts(f32),
}

impl Signal {
    pub fn sample(self, n: u64, rate: u32) -> f32 {
        let tone = |hz: f32| {
            let phase = (n as f64 * f64::from(hz) / f64::from(rate)).fract() as f32;
            0.3 * (phase * TAU).sin()
        };
        match self {
            Self::Silence => 0.0,
            Self::Tone(hz) => tone(hz),
            Self::Bursts(hz) if n % u64::from(rate) < u64::from(rate) / 10 => tone(hz),
            Self::Bursts(_) => 0.0,
        }
    }
}

/// How loud `hz` is in `samples`: the amplitude of that tone.
pub fn tone_level(samples: &[f32], hz: f32, rate: u32) -> f32 {
    let step = TAU * hz / rate as f32;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in samples.iter().enumerate() {
        re += sample * (step * n as f32).cos();
        im += sample * (step * n as f32).sin();
    }
    2.0 * f32::hypot(re, im) / samples.len() as f32
}

/// What the fake devices saw. Times are milliseconds since 1970, so that another program on
/// the same computer can compare them with its own.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Record>>);

#[derive(Clone, Default, Debug)]
pub struct Record {
    /// When each burst went into the microphone.
    pub sent: Vec<f64>,
    /// When each burst came out of the speaker.
    pub heard: Vec<f64>,
    /// The level of the tone that the detector listens for, every 10 ms.
    pub levels: Vec<f32>,
}

impl Log {
    pub fn read(&self) -> Record {
        self.0.lock().expect("poisoned").clone()
    }

    pub fn clear(&self) {
        *self.0.lock().expect("poisoned") = Record::default();
    }
}

impl Record {
    /// For each burst that was heard, the milliseconds since the last one that was sent before.
    pub fn delays(sent: &[f64], heard: &[f64]) -> Vec<f64> {
        heard
            .iter()
            .filter_map(|heard| {
                let sent = sent.iter().rev().find(|sent| *sent <= heard)?;
                Some(heard - sent)
            })
            .collect()
    }

    /// Share of the time, from 0 to 1, in which the tone was there at more than half of its level.
    pub fn presence(&self) -> f32 {
        let present = self.levels.iter().filter(|level| **level > 0.15).count();
        present as f32 / self.levels.len().max(1) as f32
    }
}

pub struct FakeDevices {
    pub microphone: Signal,
    /// The tone that the speaker listens for.
    pub listen: f32,
    pub rates: (u32, u32),
    pub log: Log,
    /// Fails like a headset that is switched off. The next one works.
    pub fail_after: Option<Duration>,
}

impl FakeDevices {
    pub fn new(microphone: Signal, listen: f32) -> Self {
        Self { microphone, listen, rates: (48_000, 48_000), log: Log::default(), fail_after: None }
    }
}

struct Stop(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
        if let Some(thread) = self.1.take() {
            let _ = thread.join();
        }
    }
}

impl Devices for FakeDevices {
    fn open(&mut self, mut ends: Ends<'_>) -> Result<Stream> {
        let (input_rate, output_rate) = self.rates;
        let mut microphone = ends.microphone(input_rate);
        let mut speaker = ends.speaker(output_rate);
        let lost = ends.lost();
        let (signal, listen, log) = (self.microphone, self.listen, self.log.clone());
        let fail_after = self.fail_after.take();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            let started = Instant::now();
            let mut quiet = 0;
            for tick in 0u64.. {
                if stopped.load(Relaxed) {
                    return;
                }
                if fail_after.is_some_and(|after| started.elapsed() > after) {
                    return lost();
                }
                let now = now_ms();
                let len = u64::from(input_rate) / 100;
                if matches!(signal, Signal::Bursts(_)) && tick % 100 == 0 {
                    log.0.lock().expect("poisoned").sent.push(now);
                }
                microphone
                    .push((tick * len..(tick + 1) * len).map(|n| signal.sample(n, input_rate)));

                let heard: Vec<f32> = speaker.pull(output_rate as usize / 100).collect();
                let level = tone_level(&heard, listen, output_rate);
                {
                    let mut log = log.0.lock().expect("poisoned");
                    log.levels.push(level);
                    if level > 0.05 {
                        // A new burst comes after at least 300 ms without one.
                        if quiet > 30 {
                            log.heard.push(now);
                        }
                        quiet = 0;
                    } else {
                        quiet += 1;
                    }
                }
                let next = started + Duration::from_millis(10) * (tick as u32 + 1);
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Ok(Box::new(Stop(stop, Some(thread))))
    }
}

pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0
}

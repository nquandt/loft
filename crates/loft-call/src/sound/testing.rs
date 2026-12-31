//! Devices that open nothing: a tone instead of a microphone, and an ear for one tone instead of
//! a speaker. They keep the time of a real sound card.

use std::{
    f32::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};

use super::devices::{Devices, Ends, Stream};

/// How loud the tone was in the last 10 ms, from 0 to 1.
#[derive(Clone, Default)]
pub struct Ear(Arc<AtomicU32>);

impl Ear {
    pub fn level(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
}

#[derive(Clone)]
pub struct FakeDevices {
    /// The tone of the microphone, in Hz.
    pub makes: f32,
    pub hears: f32,
    pub ear: Ear,
    /// Of the microphone and of the speaker.
    pub rates: (u32, u32),
    /// There is no microphone.
    pub missing: bool,
    /// The first time it opens, it goes away after this, like a headset that is switched off.
    pub fails_after: Option<Duration>,
}

impl FakeDevices {
    pub fn new(makes: f32, hears: f32) -> Self {
        Self {
            makes,
            hears,
            ear: Ear::default(),
            rates: (48_000, 48_000),
            missing: false,
            fails_after: None,
        }
    }
}

struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

impl Devices for FakeDevices {
    fn open(&mut self, mut ends: Ends<'_>) -> Result<Stream> {
        if self.missing {
            bail!("no microphone");
        }
        let (rate_in, rate_out) = self.rates;
        let (mut microphone, mut speaker) = (ends.microphone(rate_in), ends.speaker(rate_out));
        let lost = ends.lost();
        let (makes, hears, ear) = (self.makes, self.hears, self.ear.clone());
        let fails_after = self.fails_after.take();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let started = Instant::now();
            let step = u64::from(rate_in) / 100;
            for tick in 0u32.. {
                if stopped.load(Relaxed) {
                    break;
                }
                if fails_after.is_some_and(|after| started.elapsed() > after) {
                    lost();
                    break;
                }
                let from = u64::from(tick) * step;
                microphone.push((from..from + step).map(|n| tone(n, makes, rate_in)));
                let sound: Vec<f32> = speaker.pull(rate_out as usize / 100).collect();
                ear.0.store(level(&sound, hears, rate_out).to_bits(), Relaxed);
                let next = started + Duration::from_millis(10) * (tick + 1);
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            ear.0.store(0, Relaxed);
        });
        Ok(Box::new(Stop(stop)))
    }
}

/// Half a second on and half a second off, because a steady tone is noise for the noise
/// suppression.
fn tone(n: u64, hz: f32, rate: u32) -> f32 {
    if n % u64::from(rate) > u64::from(rate) / 2 {
        return 0.0;
    }
    let phase = (n as f64 * f64::from(hz) / f64::from(rate)).fract() as f32;
    0.3 * (phase * TAU).sin()
}

/// The amplitude of one tone.
fn level(sound: &[f32], hz: f32, rate: u32) -> f32 {
    let step = TAU * hz / rate as f32;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, sample) in sound.iter().enumerate() {
        re += sample * (step * n as f32).cos();
        im += sample * (step * n as f32).sin();
    }
    2.0 * f32::hypot(re, im) / sound.len() as f32
}

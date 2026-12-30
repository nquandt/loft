//! A computer in a room: what the speaker plays comes back into the microphone. It runs faster
//! than real time, and always the same way.

use std::time::Duration;

use anyhow::Result;
use ropus::{Channels, DecodeMode, Decoder};

use crate::{Core, Settings};

const RATE: u32 = 48_000;
const STEP: usize = 480;

#[derive(Clone, Copy, Debug)]
pub struct Room {
    /// From the engine to the speaker, through the air, and back to the engine.
    pub delay_ms: usize,
    /// Level of the echo against what is played.
    pub echo_db: f32,
    /// How far the speaker bends loud sounds. 0 is a perfect one.
    pub distortion: f32,
    /// How much faster the clock of the microphone is, in parts per million.
    pub drift_ppm: f32,
    /// Level of steady noise in the room.
    pub noise_db: f32,
}

impl Default for Room {
    fn default() -> Self {
        Self { delay_ms: 40, echo_db: -6.0, distortion: 0.0, drift_ppm: 0.0, noise_db: -70.0 }
    }
}

/// What happened, all at 48 kHz and of the same length.
pub struct Recording {
    pub echo: Vec<f32>,
    /// The local voice, as it was given.
    pub voice: Vec<f32>,
    /// What the other person would hear.
    pub sent: Vec<f32>,
}

pub fn db(ratio: f32) -> f32 {
    20.0 * ratio.max(1e-9).log10()
}

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Loudness from `from` to `to`, in seconds.
pub fn loudness(samples: &[f32], from: f32, to: f32) -> f32 {
    let part = &samples[(from * RATE as f32) as usize..(to * RATE as f32) as usize];
    (part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32).sqrt()
}

/// How loud the voice of `alone` still is inside `sent`, in dB: the median over pieces of 50 ms.
/// `alone` is the result of the same room without the other person, so both went through the
/// same filters. Other sounds in `sent` do not count.
pub fn kept_db(alone: &[f32], sent: &[f32], from: f32, to: f32) -> f32 {
    type Piece = [f32; STEP * 5];
    let dot = |a: &Piece, b: &Piece| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let range = (from * RATE as f32) as usize..(to * RATE as f32) as usize;
    let mut kept: Vec<f32> = alone[range.clone()]
        .as_chunks()
        .0
        .iter()
        .zip(sent[range].as_chunks().0)
        .filter(|(alone, _)| dot(alone, alone) / alone.len() as f32 > 0.02 * 0.02)
        .map(|(alone, sent)| dot(alone, sent).max(0.0) / dot(alone, alone))
        .collect();
    kept.sort_by(f32::total_cmp);
    db(kept.get(kept.len() / 2).copied().unwrap_or(0.0))
}

/// The walls: a direct sound, then noise that dies away in 200 ms.
fn walls(echo_db: f32) -> Vec<(usize, f32)> {
    let mut random = Random(7);
    let mut taps = vec![(0, 1.0)];
    // One tap in 8 samples is enough for a dense sound, and 8 times faster.
    for at in (96..RATE as usize / 5).step_by(8) {
        taps.push((
            at + random.next() as usize % 8,
            0.12 * random.sample() * (-(at as f32) / 1600.0).exp(),
        ));
    }
    let power: f32 = taps.iter().map(|(_, tap)| tap * tap).sum();
    let scale = gain(echo_db) / power.sqrt();
    taps.iter().map(|(at, tap)| (*at, tap * scale)).collect()
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// From -1 to 1.
    fn sample(&mut self) -> f32 {
        self.next() as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// `far` arrives in packets and is played. `voice` speaks in the room.
pub fn run(settings: Settings, room: Room, far: &[f32], voice: &[f32]) -> Result<Recording> {
    let plain = Settings {
        echo_cancellation: false,
        noise_suppression: false,
        automatic_gain: false,
        ..settings
    };
    let mut other = Core::new(plain)?;
    let mut core = Core::new(settings)?;
    let mut decoder = Decoder::new(RATE, Channels::Mono).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let walls = walls(room.echo_db);
    let mut random = Random(99);
    let noise = gain(room.noise_db) * 3f32.sqrt();

    let steps = far.len().min(voice.len()) / STEP;
    let len = steps * STEP;
    // The echo of the past and the near future, on the clock of the speaker.
    let mut air = vec![0.0; len + room.delay_ms * 48 + RATE as usize];
    let (mut echo, mut sent) = (Vec::with_capacity(len), Vec::with_capacity(len));
    for step in 0..steps {
        let range = step * STEP..(step + 1) * STEP;
        let now = Duration::from_millis(10) * step as u32;
        if let Some(packet) = other.capture(&far[range.clone()], RATE)? {
            core.receive(&packet, now);
        }
        let mut played = [0.0; STEP];
        core.play(&mut played, RATE, now)?;
        for (n, sample) in played.iter().enumerate() {
            let bent = if room.distortion > 0.0 {
                (sample * room.distortion).tanh() / room.distortion
            } else {
                *sample
            };
            for (at, tap) in &walls {
                air[range.start + n + room.delay_ms * 48 + at] += bent * tap;
            }
        }
        let mut heard = [0.0; STEP];
        for (n, heard) in heard.iter_mut().enumerate() {
            let at = (range.start + n) as f64 * (1.0 - f64::from(room.drift_ppm) * 1e-6);
            let (whole, part) = (at as usize, at.fract() as f32);
            let back = air[whole] * (1.0 - part) + air[whole + 1] * part;
            echo.push(back);
            *heard = back + voice[range.start + n] + noise * random.sample();
        }
        if let Some(packet) = core.capture(&heard, RATE)? {
            let mut pcm = [0i16; 2 * STEP];
            decoder
                .decode(&packet.opus, &mut pcm, DecodeMode::Normal)
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            sent.extend(pcm.iter().map(|sample| f32::from(*sample) / 32768.0));
        }
    }
    sent.resize(len, 0.0);
    Ok(Recording { echo, voice: voice[..len].to_vec(), sent })
}

/// Sounds a little like speech: syllables of a voiced buzz with pauses. For tests that need no
/// recording.
pub fn fake_voice(seconds: usize, pitch: f32, seed: u32) -> Vec<f32> {
    let mut random = Random(seed);
    let mut out = Vec::new();
    let len = seconds * RATE as usize;
    let mut phase = 0f32;
    while out.len() < len {
        let syllable = 6000 + random.next() as usize % 8000;
        let pitch = pitch * (1.0 + 0.2 * random.sample());
        let formant = 500.0 + 900.0 * random.sample().abs();
        let loud = 0.15 + 0.1 * random.sample();
        for n in 0..syllable {
            let shape = (std::f32::consts::PI * n as f32 / syllable as f32).sin();
            phase = (phase + pitch / RATE as f32).fract();
            let buzz: f32 = (1..24)
                .map(|k| {
                    let hz = pitch * k as f32;
                    let weight = 1.0 / (1.0 + ((hz - formant) / 300.0).powi(2)) + 0.03;
                    weight * (std::f32::consts::TAU * phase * k as f32).sin()
                })
                .sum();
            out.push(loud * shape * buzz + 0.01 * shape * random.sample());
        }
        out.extend(std::iter::repeat_n(0.0, 2000 + random.next() as usize % 9000));
    }
    out.truncate(len);
    out
}

//! libWebRTC's echo canceller, noise suppression and gain in a simulated room. The rooms and the
//! table are those of `trials/voice-native`, so the two can be compared. No device is opened.
//!
//! `cargo run --release --example echo -- far.wav voice.wav`
//! Both files: 48 kHz, 16 bit, one channel, 8 seconds or more of speech.

use anyhow::{Context, Result, ensure};
use libwebrtc::native::apm::AudioProcessingModule;
use voice_engine::testing::room::{Room, db, kept_db, loudness};

const RATE: usize = 48_000;
const STEP: usize = 480;

fn read(path: &str) -> Result<Vec<f32>> {
    let mut file = hound::WavReader::open(path).with_context(|| path.to_owned())?;
    ensure!(file.spec().sample_rate == 48_000 && file.spec().channels == 1, "{path}: 48 kHz mono");
    file.samples::<i16>().map(|s| Ok(f32::from(s?) / 32768.0)).collect()
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn sample(&mut self) -> f32 {
        self.next() as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The direct sound, then noise that dies away in 200 ms.
fn walls(echo_db: f32) -> Vec<(usize, f32)> {
    let mut random = Random(7);
    let mut taps = vec![(0, 1.0)];
    for at in (96..RATE / 5).step_by(8) {
        let late = at + random.next() as usize % 8;
        taps.push((late, 0.12 * random.sample() * (-(at as f32) / 1600.0).exp()));
    }
    let power: f32 = taps.iter().map(|(_, tap)| tap * tap).sum();
    taps.iter().map(|(at, tap)| (*at, tap * gain(echo_db) / power.sqrt())).collect()
}

/// The echo as it was, and what the other person would hear.
fn run(echo_on: bool, room: Room, far: &[f32], voice: &[f32]) -> Result<(Vec<f32>, Vec<f32>)> {
    let mut clean = AudioProcessingModule::new(echo_on, true, true, true);
    let walls = walls(room.echo_db);
    let mut random = Random(99);
    let noise = gain(room.noise_db) * 3f32.sqrt();
    let mut air = vec![0.0; far.len() + room.delay_ms * 48 + RATE];
    let (mut echo, mut sent) = (vec![], vec![]);
    for (step, far) in far.as_chunks::<STEP>().0.iter().enumerate() {
        let from = step * STEP;
        let mut played = far.map(|it| (it * 32767.0) as i16);
        clean.process_reverse_stream(&mut played, RATE as i32, 1)?;
        for (n, sample) in played.iter().enumerate() {
            let sample = f32::from(*sample) / 32768.0;
            let bent = match room.distortion {
                0.0 => sample,
                by => (sample * by).tanh() / by,
            };
            for (at, tap) in &walls {
                air[from + n + room.delay_ms * 48 + at] += bent * tap;
            }
        }
        let mut heard = [0i16; STEP];
        for (n, heard) in heard.iter_mut().enumerate() {
            let at = (from + n) as f64 * (1.0 - f64::from(room.drift_ppm) * 1e-6);
            let (whole, part) = (at as usize, at.fract() as f32);
            let back = air[whole] * (1.0 - part) + air[whole + 1] * part;
            echo.push(back);
            *heard = ((back + voice[from + n] + noise * random.sample()) * 32767.0) as i16;
        }
        // The program does not know the way through the air. The canceller must find it.
        clean.set_stream_delay_ms(0)?;
        clean.process_stream(&mut heard, RATE as i32, 1)?;
        sent.extend(heard.map(|it| f32::from(it) / 32768.0));
    }
    Ok((echo, sent))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (far, voice) =
        (read(args.first().context("far.wav")?)?, read(args.get(1).context("voice.wav")?)?);
    // 0 to 16 s: only the other person. 16 to 24 s: both. 24 to 32 s: only the local voice.
    let at = |samples: &[f32], n: usize| samples[n % samples.len()];
    let far: Vec<f32> =
        (0..32 * RATE).map(|n| if n < 24 * RATE { at(&far, n) } else { 0.0 }).collect();
    let voice: Vec<f32> =
        (0..32 * RATE).map(|n| if n < 16 * RATE { 0.0 } else { at(&voice, n) }).collect();
    let room = Room::default();
    let all =
        Room { delay_ms: 150, echo_db: 0.0, distortion: 6.0, drift_ppm: 100.0, noise_db: -45.0 };
    println!(
        "| Room | Echo removed, first 2 s | after 4 s | Voice alone | Voice while both speak |"
    );
    println!("| --- | --- | --- | --- | --- |");
    let started = std::time::Instant::now();
    let cases = [
        ("no canceller", false, room),
        ("quiet room, 40 ms", true, room),
        ("delay 10 ms", true, Room { delay_ms: 10, ..room }),
        ("delay 150 ms", true, Room { delay_ms: 150, ..room }),
        ("delay 300 ms", true, Room { delay_ms: 300, ..room }),
        ("echo as loud as played", true, Room { echo_db: 0.0, ..room }),
        ("cheap speaker", true, Room { distortion: 6.0, ..room }),
        ("clocks 100 ppm apart", true, Room { drift_ppm: 100.0, ..room }),
        ("noise at -45 dB", true, Room { noise_db: -45.0, ..room }),
        ("all of it", true, all),
    ];
    let count = cases.len();
    for (name, on, room) in cases {
        let (echo, sent) = run(on, room, &far, &voice)?;
        let (_, alone) = run(on, room, &vec![0.0; far.len()], &voice)?;
        let removed = |from, to| db(loudness(&echo, from, to) / loudness(&sent, from, to));
        println!(
            "| {name} | {:.0} dB | {:.0} dB | {:+.0} dB | {:+.0} dB |",
            removed(0.3, 2.0),
            removed(4.0, 16.0),
            db(loudness(&sent, 26.0, 32.0) / loudness(&voice, 26.0, 32.0)),
            kept_db(&alone, &sent, 17.0, 24.0),
        );
    }
    let share = 100.0 * started.elapsed().as_secs_f32() / (count * 2 * 32) as f32;
    println!("\n{share:.2} % of one processor core, with the simulation");
    Ok(())
}

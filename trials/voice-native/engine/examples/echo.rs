//! Measures the echo canceller in a simulated room. No device is opened.
//!
//! `cargo run --release --example echo -- far.wav voice.wav [folder for the results]`
//! Both files: 48 kHz, 16 bit, one channel, 8 seconds or more of speech.

use anyhow::{Context, Result, ensure};
use voice_engine::{
    Settings,
    testing::room::{Room, db, kept_db, loudness, run},
};

const RATE: usize = 48_000;

fn read(path: &str) -> Result<Vec<f32>> {
    let mut file = hound::WavReader::open(path).with_context(|| path.to_owned())?;
    ensure!(file.spec().sample_rate == 48_000 && file.spec().channels == 1, "{path}: 48 kHz mono");
    file.samples::<i16>().map(|s| Ok(f32::from(s?) / 32768.0)).collect()
}

fn write(path: String, samples: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut file = hound::WavWriter::create(path, spec)?;
    for sample in samples {
        file.write_sample((sample * 32768.0) as i16)?;
    }
    Ok(file.finalize()?)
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

    let on = Settings::default();
    let off = Settings { echo_cancellation: false, ..on };
    let room = Room::default();
    let cases = [
        ("no canceller", off, room),
        ("quiet room, 40 ms", on, room),
        ("delay 10 ms", on, Room { delay_ms: 10, ..room }),
        ("delay 150 ms", on, Room { delay_ms: 150, ..room }),
        ("delay 300 ms", on, Room { delay_ms: 300, ..room }),
        ("echo as loud as played", on, Room { echo_db: 0.0, ..room }),
        ("cheap speaker", on, Room { distortion: 6.0, ..room }),
        ("clocks 100 ppm apart", on, Room { drift_ppm: 100.0, ..room }),
        ("noise at -45 dB", on, Room { noise_db: -45.0, ..room }),
        (
            "all of it",
            on,
            Room {
                delay_ms: 150,
                echo_db: 0.0,
                distortion: 6.0,
                drift_ppm: 100.0,
                noise_db: -45.0,
            },
        ),
    ];
    println!(
        "| Room | Echo removed, first 2 s | after 4 s | Left over | Voice alone | Voice while both speak |"
    );
    println!("| --- | --- | --- | --- | --- | --- |");
    // Per case: two times 32 s in the engine, and a simple core for the other person.
    let started = std::time::Instant::now();
    let count = cases.len();
    for (name, settings, room) in cases {
        let result = run(settings, room, &far, &voice)?;
        let alone = run(settings, room, &vec![0.0; far.len()], &voice)?;
        let removed =
            |from, to| db(loudness(&result.echo, from, to) / loudness(&result.sent, from, to));
        println!(
            "| {name} | {:.0} dB | {:.0} dB | {:.0} dB | {:+.0} dB | {:+.0} dB |",
            removed(0.3, 2.0),
            removed(4.0, 16.0),
            db(loudness(&result.sent, 4.0, 16.0)),
            db(loudness(&result.sent, 26.0, 32.0) / loudness(&result.voice, 26.0, 32.0)),
            kept_db(&alone.sent, &result.sent, 17.0, 24.0),
        );
        if let Some(folder) = args.get(2) {
            let name = name.replace([' ', ','], "-");
            write(format!("{folder}/{name}-sent.wav"), &result.sent)?;
            write(format!("{folder}/{name}-echo.wav"), &result.echo)?;
        }
    }
    let spoken = (count * 2 * 32) as f32;
    println!(
        "\n{:.2} % of one processor core for a call, with the simulation",
        100.0 * started.elapsed().as_secs_f32() / spoken
    );
    Ok(())
}

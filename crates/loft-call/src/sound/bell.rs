//! What a person hears while someone calls: the same two tones as in the web app.

use std::{
    f32::consts::TAU,
    sync::mpsc::{Sender, channel},
    thread,
};

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Rings until it is dropped. It opens only the speaker.
pub(crate) struct Bell(#[allow(dead_code)] Sender<()>);

impl Bell {
    pub fn ring() -> Self {
        let (keep, end) = channel::<()>();
        // The stream stays on its thread.
        let ring = move || match open() {
            Ok(_stream) => drop(end.recv()),
            Err(error) => log::warn!("the bell is silent: {error:#}"),
        };
        if let Err(error) = thread::Builder::new().name("bell".into()).spawn(ring) {
            log::warn!("the bell is silent: {error}");
        }
        Self(keep)
    }
}

fn open() -> Result<cpal::Stream> {
    let output = cpal::default_host().default_output_device().context("no speaker")?;
    let config = output.default_output_config().context("speaker")?.config();
    let (channels, rate) = (usize::from(config.channels.max(1)), config.sample_rate as f32);
    let mut position = 0u64;
    let stream = output.build_output_stream(
        config,
        move |data: &mut [f32], _: &_| {
            for frame in data.chunks_exact_mut(channels) {
                frame.fill(tone(position as f32 / rate % 2.5));
                position += 1;
                // Before the numbers get too large for exact seconds.
                if position as f32 >= rate * 250.0 {
                    position = 0;
                }
            }
        },
        |error| log::warn!("bell: {error}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

/// `at` is in seconds since this ring began.
fn tone(at: f32) -> f32 {
    [(0.0, 660.0), (0.22, 880.0)]
        .into_iter()
        .filter(|(start, _)| (*start..start + 0.6).contains(&at))
        .map(|(start, hz)| {
            let since = at - start;
            let loud = 0.25 * (since / 0.03).min(1.0) * (-(since - 0.03).max(0.0) * 8.0).exp();
            loud * (since * hz % 1.0 * TAU).sin()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::tone;

    #[test]
    fn it_rings_and_then_rests() {
        let peak = |from: u32, to: u32| {
            (from..to).map(|n| tone(n as f32 / 48_000.0).abs()).fold(0.0, f32::max)
        };
        assert!((0.2..0.5).contains(&peak(0, 24_000)));
        assert_eq!(peak(48_000, 120_000), 0.0);
    }
}

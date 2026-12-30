use anyhow::{Context, Result};
use cpal::{
    Error, ErrorKind,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::{
    Stream,
    devices::{Devices, Ends},
};

/// The default microphone and speaker of the computer.
///
/// Opening it uses the real microphone. On macOS the first time asks the person for permission.
pub struct SoundCard;

impl Devices for SoundCard {
    fn open(&mut self, mut ends: Ends<'_>) -> Result<Stream> {
        let host = cpal::default_host();
        let input = host.default_input_device().context("no microphone")?;
        let output = host.default_output_device().context("no speaker")?;

        let config = input.default_input_config().context("microphone")?.config();
        let channels = usize::from(config.channels.max(1));
        let mut microphone = ends.microphone(config.sample_rate);
        let capture = input
            .build_input_stream(
                config,
                // Only the first channel. The others are often empty or the same.
                move |data: &[f32], _: &_| microphone.push(data.iter().step_by(channels).copied()),
                on_error(ends.lost()),
                None,
            )
            .context("open the microphone")?;

        let config = output.default_output_config().context("speaker")?.config();
        let channels = usize::from(config.channels.max(1));
        let mut speaker = ends.speaker(config.sample_rate);
        let playback = output
            .build_output_stream(
                config,
                move |data: &mut [f32], _: &_| {
                    let samples = speaker.pull(data.len() / channels);
                    for (frame, sample) in data.chunks_exact_mut(channels).zip(samples) {
                        frame.fill(sample);
                    }
                },
                on_error(ends.lost()),
                None,
            )
            .context("open the speaker")?;

        playback.play()?;
        capture.play()?;
        Ok(Box::new((capture, playback)))
    }
}

fn on_error(lost: impl Fn() + Send + 'static) -> impl FnMut(Error) + Send + 'static {
    move |err| match err.kind() {
        // The stream goes on.
        ErrorKind::Xrun | ErrorKind::RealtimeDenied => tracing::debug!("audio device: {err}"),
        // Also for `DeviceChanged`: macOS moves the stream to the new default device by itself,
        // but the new device may have another sample rate.
        _ => {
            tracing::warn!("audio device: {err}");
            lost();
        }
    }
}

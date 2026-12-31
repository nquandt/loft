//! What happens to the samples. No threads, no devices and no clock.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use neteq::{
    AudioFrame, Config as NetEqConfig, NetEq, RtpHeader, RtpPacketInfo, SdpAudioFormat,
    api::clock::SimulatedClock,
};
use ropus::{Application, Bitrate, Channels, Encoder, InbandFec};
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{
        EchoCanceller, GainController2, HighPassFilter, MaxProcessingRate, NoiseSuppression,
        Pipeline,
    },
};

pub const RATE: u32 = 48_000;
/// Samples in 10 ms, the step of libWebRTC, the echo canceller and the jitter buffer.
pub const STEP: usize = RATE as usize / 100;
/// Samples in one frame for the relay, as `relay-audio.js` makes them.
const FRAME: usize = 2 * STEP;
/// Only a name between this file and the jitter buffer.
const PAYLOAD_TYPE: u8 = 111;

pub struct Core {
    processing: AudioProcessing,
    encoder: Encoder,
    /// Voice that does not fill a frame yet.
    frame: Vec<i16>,
    jitter: NetEq,
    clock: SimulatedClock,
    received: AudioFrame,
}

impl Core {
    pub fn new() -> Result<Self> {
        let processing = AudioProcessing::builder()
            .config(Config {
                pipeline: Pipeline {
                    maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
                    ..Default::default()
                },
                high_pass_filter: Some(HighPassFilter::default()),
                echo_canceller: Some(EchoCanceller::default()),
                noise_suppression: Some(NoiseSuppression::default()),
                gain_controller2: Some(GainController2 {
                    adaptive_digital: Some(Default::default()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .build();
        let encoder = Encoder::builder(RATE, Channels::Mono, Application::Voip)
            .bitrate(Bitrate::Bits(24_000))
            .inband_fec(InbandFec::Forced)
            .packet_loss_perc(10)
            .build()
            .context("Opus encoder")?;
        let clock = SimulatedClock::default();
        let config = NetEqConfig { enable_fast_accelerate: true, ..Default::default() };
        let mut jitter = NetEq::builder(config).clock(Arc::new(clock.clone())).build();
        // WebRTC always names two channels for Opus.
        jitter.set_codecs(&BTreeMap::from([(
            i32::from(PAYLOAD_TYPE),
            SdpAudioFormat::new("opus", RATE as i32, 2),
        )]));
        let received = AudioFrame::new();
        Ok(Self { processing, encoder, frame: Vec::new(), jitter, clock, received })
    }

    /// Takes 10 ms of the microphone at `rate`, and gives the voice without echo and noise.
    pub fn clean(&mut self, samples: &[f32], rate: u32) -> Result<[i16; STEP]> {
        let mut clean = [0.0; STEP];
        self.processing
            .process_capture_f32_with_config(
                &[samples],
                &StreamConfig::new(rate, 1),
                &StreamConfig::new(RATE, 1),
                &mut [&mut clean],
            )
            .context("microphone samples")?;
        // `as` keeps samples that are too loud within the range.
        Ok(clean.map(|sample| (sample * 32768.0) as i16))
    }

    /// Every second step gives a frame.
    pub fn encode(&mut self, voice: &[i16; STEP]) -> Result<Option<Vec<u8>>> {
        self.frame.extend(voice);
        if self.frame.len() < FRAME {
            return Ok(None);
        }
        let mut opus = vec![0; 1275];
        let len = self.encoder.encode(&self.frame, &mut opus).context("encode")?;
        opus.truncate(len);
        self.frame.clear();
        Ok(Some(opus))
    }

    /// Nothing goes to the relay now.
    pub fn forget(&mut self) {
        self.frame.clear();
    }

    /// Takes a frame from the relay. `now` is any clock that only goes forward.
    pub fn receive(&mut self, number: u32, opus: &[u8], now: Duration) {
        self.clock.set_time_us(now.as_micros() as i64);
        let header = RtpHeader {
            payload_type: PAYLOAD_TYPE,
            sequence_number: number as u16,
            timestamp: number.wrapping_mul(FRAME as u32),
            ..Default::default()
        };
        let info = RtpPacketInfo::new(&header, Some(now.as_micros() as i64));
        // Anything can come from the other side, so a bad frame is only skipped.
        if let Err(error) = self.jitter.insert_packet(&header, opus, info) {
            log::debug!("a frame was skipped: {error}");
        }
    }

    /// The next 10 ms from the relay.
    pub fn relayed(&mut self, now: Duration) -> [f32; STEP] {
        self.clock.set_time_us(now.as_micros() as i64);
        let mut sound = [0.0; STEP];
        match self.jitter.get_audio(&mut self.received, None) {
            Ok(_) => {
                let channels = self.received.num_channels.max(1);
                let frames = self.received.data().chunks_exact(channels);
                for (to, from) in sound.iter_mut().zip(frames) {
                    let sum: f32 = from.iter().map(|sample| f32::from(*sample)).sum();
                    *to = sum / channels as f32 / 32768.0;
                }
            }
            Err(error) => log::debug!("silence instead of sound: {error}"),
        }
        sound
    }

    /// Gives `out` what the speaker plays at `rate`, and remembers it as a possible echo.
    pub fn play(&mut self, sound: &[f32; STEP], out: &mut [f32], rate: u32) -> Result<()> {
        self.processing
            .process_render_f32_with_config(
                &[sound],
                &StreamConfig::new(RATE, 1),
                &StreamConfig::new(rate, 1),
                &mut [out],
            )
            .context("speaker samples")
    }

    /// How long sound of the relay waits, in ms, and how many samples were made up.
    pub fn statistics(&self) -> (u32, u64) {
        let count = self.jitter.lifetime_statistics();
        let concealed = count.concealed_samples - count.silent_concealed_samples;
        (self.jitter.filtered_current_delay_ms().max(0) as u32, concealed)
    }
}

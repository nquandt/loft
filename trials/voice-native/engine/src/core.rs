use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use neteq::{
    AudioFrame, Config as NetEqConfig, NetEq, NetEqLifetimeStatistics, RtpHeader, RtpPacketInfo,
    SdpAudioFormat, api::clock::SimulatedClock,
};
use ropus::{Application, Bitrate, Channels, Encoder, InbandFec};
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{
        EchoCanceller, GainController2, HighPassFilter, MaxProcessingRate, NoiseSuppression,
        Pipeline,
    },
};

use crate::Packet;

const OPUS_RATE: u32 = 48_000;
/// Samples in 10 ms, the step of the echo canceller and of the jitter buffer.
const STEP: usize = OPUS_RATE as usize / 100;
/// Samples in one packet.
const FRAME: usize = 2 * STEP;
/// Only a name between this file and the jitter buffer.
const PAYLOAD_TYPE: u8 = 111;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub automatic_gain: bool,
    /// Bits per second.
    pub bitrate: u32,
    /// The encoder adds repair data as if this share of packets were lost.
    pub expected_loss_percent: u8,
    /// Number of the first packet. Tests start near 65,535 to see the wrap in RTP.
    pub first_sequence: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            automatic_gain: true,
            bitrate: 32_000,
            expected_loss_percent: 10,
            first_sequence: 0,
        }
    }
}

/// Everything that happens to the sound. No I/O: the caller brings samples, packets and the time.
pub struct Core {
    processing: AudioProcessing,
    encoder: Encoder,
    /// Processed microphone samples that do not fill a packet yet.
    frame: Vec<i16>,
    sequence: u64,
    timestamp: u64,
    muted: bool,
    jitter: NetEq,
    clock: SimulatedClock,
    received: AudioFrame,
}

impl Core {
    pub fn new(settings: Settings) -> Result<Self> {
        let processing = AudioProcessing::builder()
            .config(Config {
                pipeline: Pipeline {
                    maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
                    ..Default::default()
                },
                high_pass_filter: Some(HighPassFilter::default()),
                echo_canceller: settings.echo_cancellation.then(EchoCanceller::default),
                noise_suppression: settings.noise_suppression.then(NoiseSuppression::default),
                gain_controller2: settings.automatic_gain.then(|| GainController2 {
                    adaptive_digital: Some(Default::default()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .build();
        let encoder = Encoder::builder(OPUS_RATE, Channels::Mono, Application::Voip)
            .bitrate(Bitrate::Bits(settings.bitrate))
            .inband_fec(InbandFec::Forced)
            .packet_loss_perc(settings.expected_loss_percent)
            .build()
            .context("Opus encoder")?;
        let clock = SimulatedClock::default();
        let mut jitter =
            NetEq::builder(NetEqConfig { enable_fast_accelerate: true, ..Default::default() })
                .clock(Arc::new(clock.clone()))
                .build();
        // WebRTC always names two channels for Opus. `stereo=0` still gives one.
        jitter.set_codecs(&BTreeMap::from([(
            i32::from(PAYLOAD_TYPE),
            SdpAudioFormat::new("opus", OPUS_RATE as i32, 2),
        )]));
        Ok(Self {
            processing,
            encoder,
            frame: Vec::with_capacity(FRAME),
            sequence: settings.first_sequence.into(),
            timestamp: 0,
            muted: false,
            jitter,
            clock,
            received: AudioFrame::new(),
        })
    }

    /// Silence goes out while muted, so the connection stays alive. The echo canceller goes on.
    pub fn mute(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// Takes 10 ms from the microphone at `rate`. Every second call gives a packet.
    pub fn capture(&mut self, samples: &[f32], rate: u32) -> Result<Option<Packet>> {
        let mut clean = [0.0; STEP];
        self.processing
            .process_capture_f32_with_config(
                &[samples],
                &StreamConfig::new(rate, 1),
                &StreamConfig::new(OPUS_RATE, 1),
                &mut [&mut clean],
            )
            .context("microphone samples")?;
        if self.muted {
            clean.fill(0.0);
        }
        // Rust's `as` keeps samples that are too loud within the range.
        self.frame.extend(clean.iter().map(|sample| (sample * 32768.0) as i16));
        if self.frame.len() < FRAME {
            return Ok(None);
        }
        let mut opus = vec![0; 1275];
        let len = self.encoder.encode(&self.frame, &mut opus).context("encode")?;
        opus.truncate(len);
        self.frame.clear();
        let packet = Packet { sequence: self.sequence, timestamp: self.timestamp, opus };
        self.sequence += 1;
        self.timestamp += FRAME as u64;
        Ok(Some(packet))
    }

    /// Takes a packet from the network. `now` is any clock that only goes forward.
    pub fn receive(&mut self, packet: &Packet, now: Duration) {
        self.clock.set_time_us(now.as_micros() as i64);
        let header = RtpHeader {
            payload_type: PAYLOAD_TYPE,
            sequence_number: packet.sequence as u16,
            timestamp: packet.timestamp as u32,
            ..Default::default()
        };
        let info = RtpPacketInfo::new(&header, Some(now.as_micros() as i64));
        // Anything can come from the network, so a bad packet is only skipped.
        if let Err(err) = self.jitter.insert_packet(&header, &packet.opus, info) {
            tracing::debug!("packet skipped: {err}");
        }
    }

    /// Fills `out` with the next 10 ms for the speaker at `rate`.
    pub fn play(&mut self, out: &mut [f32], rate: u32, now: Duration) -> Result<()> {
        self.clock.set_time_us(now.as_micros() as i64);
        let mut mono = [0.0; STEP];
        match self.jitter.get_audio(&mut self.received, None) {
            Ok(_) => {
                let channels = self.received.num_channels.max(1);
                let frames = self.received.data().chunks_exact(channels);
                for (to, from) in mono.iter_mut().zip(frames) {
                    let sum: f32 = from.iter().map(|sample| f32::from(*sample)).sum();
                    *to = sum / channels as f32 / 32768.0;
                }
            }
            Err(err) => tracing::debug!("silence instead of sound: {err}"),
        }
        self.processing
            .process_render_f32_with_config(
                &[&mono],
                &StreamConfig::new(OPUS_RATE, 1),
                &StreamConfig::new(rate, 1),
                &mut [out],
            )
            .context("speaker samples")
    }

    pub(crate) fn statistics(&self) -> (NetEqLifetimeStatistics, i32) {
        (self.jitter.lifetime_statistics(), self.jitter.filtered_current_delay_ms())
    }
}

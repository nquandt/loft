//! The sound of one call: microphone to packets, packets to speaker.
//!
//! It knows nothing about the network. [`Audio`] runs it on real or fake [`Devices`].
//! [`Core`] is the same work without threads, clocks and devices.

mod audio;
mod core;
mod devices;
mod sound_card;
#[cfg(feature = "testing")]
pub mod testing;

pub use audio::{Audio, Levels, Outgoing, Stats};
pub use core::{Core, Settings};
pub use devices::{Devices, Ends, Microphone, Speaker, Stream};
pub use sound_card::SoundCard;

/// 20 ms of sound, coded with Opus at 48 kHz.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// Goes up by one for each packet. It does not wrap, because the encryption of WebRTC needs
    /// the whole number. RTP carries only the low 16 bits, which wrap after 22 minutes.
    pub sequence: u64,
    /// Time of the first sample, in samples at 48 kHz. It does not wrap either.
    pub timestamp: u64,
    pub opus: Vec<u8>,
}

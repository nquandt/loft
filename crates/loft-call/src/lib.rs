//! Calls of a program without a browser, with libWebRTC. It speaks the protocol of
//! `crates/loft-web/web/call.js`, so it calls browsers and other programs alike.
//!
//! It runs on a thread of its own. The program brings what the other side says ([`Heard`]) and
//! what the person wants ([`Action`]), and carries away what this side says ([`Say`]).

mod call;
#[allow(unsafe_code)]
mod no_ffmpeg;
mod permission;
mod picture;
mod sound;

use std::{io, sync::Arc, thread};

use loft_net::{CallId, CallSignal};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub use picture::Picture;
#[cfg(feature = "testing")]
pub use sound::testing;
pub use sound::{Devices, Ends, Microphone, SoundCard, Speaker, Stream};

/// Any name for the other person.
pub type Peer = [u8; 32];

pub struct Options {
    /// Opens the microphone and the speaker, for each call anew.
    pub devices: Box<dyn Fn() -> Box<dyn Devices> + Send>,
    /// Asks the system for the microphone, and rings when someone calls.
    pub real: bool,
    /// They tell this device its public address, and see nothing of the call.
    pub stun: Vec<String>,
    /// Never connects directly: for tests of the relay.
    pub relay_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            devices: Box::new(|| Box::new(SoundCard)),
            real: true,
            stun: vec!["stun:stun.cloudflare.com:3478".into()],
            relay_only: false,
        }
    }
}

/// What the person wants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Start(Peer),
    Answer,
    /// Also declines.
    HangUp,
    Mute(bool),
    /// Whether the state has [`Numbers`].
    Numbers(bool),
}

/// From the other side. Signals arrive once and in order; voice may be lost.
#[derive(Clone, Debug)]
pub enum Heard {
    Rings { peer: Peer, call: CallId },
    Signal { call: CallId, signal: CallSignal },
    Voice(Vec<u8>),
}

/// For the other side.
#[derive(Clone, Debug)]
pub enum Say {
    Ring { peer: Peer, call: CallId },
    Signal { call: CallId, signal: CallSignal },
    Voice(Vec<u8>),
}

/// The one call of this program.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub peer: Peer,
    pub phase: Phase,
    /// How the sound travels, while there is some.
    pub direct: Option<bool>,
    pub muted: bool,
    /// The microphone is gone for a while.
    pub paused: bool,
    pub they_are_muted: bool,
    pub they_show: Shows,
    pub seconds: u32,
    pub numbers: Option<Numbers>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Shows {
    #[default]
    Nothing,
    Camera,
    Screen,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Calling,
    /// They call.
    Ringing,
    Connecting,
    Talking,
    /// Why, in a word of the protocol. It is shown for some seconds.
    Ended(String),
}

/// How good the connection is. What is not known is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Numbers {
    /// There and back, in ms.
    pub trip: Option<f64>,
    /// In percent, of the sound that comes in.
    pub lost: Option<f64>,
    /// From their microphone to this speaker, in ms, about.
    pub delay: Option<f64>,
    /// Of their picture, while there is one.
    pub picture: Option<PictureNumbers>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PictureNumbers {
    pub size: (u32, u32),
    /// A second.
    pub frames: f64,
    /// In bits a second.
    pub rate: f64,
    pub lost: Option<f64>,
    pub delay: Option<f64>,
}

/// Dropping it ends the call and the thread.
pub struct Calls(UnboundedSender<call::Input>);

impl Calls {
    /// The functions run on the thread of the calls, so they must not wait. `show` gets each
    /// change, and `None` while there is no call. `see` gets each picture of the other side.
    pub fn start(
        options: Options,
        say: impl Fn(Say) + Send + 'static,
        show: impl Fn(Option<State>) + Send + 'static,
        see: impl Fn(Picture) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        let (send, receive) = unbounded_channel();
        let inputs = send.downgrade();
        thread::Builder::new().name("calls".into()).spawn(move || {
            let (say, show, see) = (Box::new(say), Box::new(show), Arc::new(see));
            runtime.block_on(call::run(options, inputs, receive, say, show, see));
        })?;
        Ok(Self(send))
    }

    pub fn act(&self, action: Action) {
        self.0.send(call::Input::Act(action)).ok();
    }

    pub fn hear(&self, heard: Heard) {
        self.0.send(call::Input::Hear(heard)).ok();
    }
}

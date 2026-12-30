//! A direct path to a browser, next to the iroh connection.
//!
//! iroh in a browser always goes through a relay. A web app and its peer therefore also open a
//! WebRTC data channel, and messages move onto it while it works. Between two native programs iroh
//! finds direct paths itself, so they open none. The iroh connection stays: it says who the
//! peer is, carries the WebRTC setup, and takes the messages back when the channel dies.
//!
//! - The setup holds the fingerprints of both DTLS certificates. It arrives over the connection
//!   that proved the device, so the channel is as private as the connection is.
//! - Each side decides for what it sends. `Start` is the last thing on the iroh stream before
//!   messages go over the channel. On the way back, `Rest` repeats what the peer did not confirm,
//!   with its place in the stream of bytes, and `Back` ends it. So nothing gets lost or doubled.
//! - Nobody gets an address before the caller names the device in `Net::allow_direct`.

mod lane;
mod negotiate;
#[cfg_attr(target_arch = "wasm32", path = "direct/rtc_web.rs")]
#[cfg_attr(all(test, not(target_arch = "wasm32")), path = "direct/rtc_fake.rs")]
#[cfg_attr(
    all(not(test), feature = "webrtc", not(target_arch = "wasm32")),
    path = "direct/rtc_native/mod.rs"
)]
mod rtc;
// The other tests use the fake one. This one has its own, which leave out a part of it.
#[allow(dead_code)]
#[cfg(all(test, feature = "webrtc", not(target_arch = "wasm32")))]
mod rtc_native;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use iroh::endpoint::SendStream;
use n0_future::time::Duration;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::mpsc;

pub use lane::Lane;
pub use negotiate::{Allowed, negotiate};

use crate::wire::{self, MAX_FRAME, WireError};

/// Between two devices, on the iroh stream. They are frames like those of `Message`, and an older
/// version skips them.
#[derive(Clone, PartialEq, Eq)]
pub enum Signal {
    /// The sender knows direct paths, and the receiver may learn its addresses. `native`: it is
    /// not a browser. The first web apps neither say that nor read it.
    Ready {
        native: bool,
    },
    /// SDP of WebRTC. The number counts the attempts of this connection.
    Offer(u32, String),
    Answer(u32, String),
    /// An ICE candidate as JSON, in the form of the browsers.
    Candidate(u32, String),
    /// The attempt is over.
    End(u32),
    /// The next message is on the channel of this attempt.
    Start(u32),
    /// Bytes that may not have arrived over the channel, from this place on.
    Rest(u64, Vec<u8>),
    /// The next message is on this stream again.
    Back,
    /// From a newer version.
    Unknown,
}

mod kind {
    pub const ALL: std::ops::RangeInclusive<u16> = 40..=49;
    pub const READY: u16 = 40;
    pub const OFFER: u16 = 41;
    pub const ANSWER: u16 = 42;
    pub const CANDIDATE: u16 = 43;
    pub const END: u16 = 44;
    pub const START: u16 = 45;
    pub const REST: u16 = 46;
    pub const BACK: u16 = 47;
}

impl Signal {
    pub fn encode(&self) -> Vec<u8> {
        // Memory is the only thing that can be missing here.
        fn fields(kind: u16, fields: &impl Serialize) -> Vec<u8> {
            postcard::to_allocvec(&(kind, fields)).unwrap_or_default()
        }
        match self {
            Self::Ready { native: false } => fields(kind::READY, &()),
            Self::Ready { native } => fields(kind::READY, native),
            Self::Offer(attempt, sdp) => fields(kind::OFFER, &(attempt, sdp)),
            Self::Answer(attempt, sdp) => fields(kind::ANSWER, &(attempt, sdp)),
            Self::Candidate(attempt, json) => fields(kind::CANDIDATE, &(attempt, json)),
            Self::End(attempt) => fields(kind::END, attempt),
            Self::Start(attempt) => fields(kind::START, attempt),
            Self::Rest(place, bytes) => fields(kind::REST, &(place, bytes)),
            Self::Back | Self::Unknown => fields(kind::BACK, &()),
        }
    }

    /// `Ok(None)` if the frame is an ordinary message.
    pub fn decode(frame: &[u8]) -> Result<Option<Self>, WireError> {
        fn fields<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WireError> {
            postcard::from_bytes(bytes).map_err(|_| WireError::Broken)
        }
        let Ok((kind, rest)) = postcard::take_from_bytes::<u16>(frame) else { return Ok(None) };
        if !kind::ALL.contains(&kind) {
            return Ok(None);
        }
        Ok(Some(match kind {
            kind::READY => Self::Ready { native: fields(rest).unwrap_or(false) },
            kind::OFFER => fields(rest).map(|(attempt, sdp)| Self::Offer(attempt, sdp))?,
            kind::ANSWER => fields(rest).map(|(attempt, sdp)| Self::Answer(attempt, sdp))?,
            kind::CANDIDATE => {
                fields(rest).map(|(attempt, json)| Self::Candidate(attempt, json))?
            }
            kind::END => Self::End(fields(rest)?),
            kind::START => Self::Start(fields(rest)?),
            kind::REST => fields(rest).map(|(place, bytes)| Self::Rest(place, bytes))?,
            kind::BACK => Self::Back,
            _ => Self::Unknown,
        }))
    }
}

/// What the task that writes has to do besides sending messages.
pub enum Order {
    Say(Signal),
    /// Send over this from now on.
    Use(Arc<Lane>),
}

/// News for the task that sets up the channel.
pub enum News {
    Signal(Signal),
    /// A candidate of this side.
    Candidate(u32, String),
    Open(u32),
    Closed(u32),
    /// The writer went back to the iroh stream.
    Lost(u32),
}

/// What the tasks of one connection share.
pub struct Shared {
    /// The newest one.
    lane: Mutex<Option<Arc<Lane>>>,
    /// Whether this side sends over a channel now.
    direct: AtomicBool,
    orders: mpsc::UnboundedSender<Order>,
    news: mpsc::UnboundedSender<News>,
}

pub type Orders = mpsc::UnboundedReceiver<Order>;
pub type NewsReceiver = mpsc::UnboundedReceiver<News>;

impl Shared {
    pub fn new() -> (Arc<Self>, Orders, NewsReceiver) {
        let (orders, take_orders) = mpsc::unbounded_channel();
        let (news, take_news) = mpsc::unbounded_channel();
        let shared = Self { lane: Mutex::default(), direct: AtomicBool::default(), orders, news };
        (Arc::new(shared), take_orders, take_news)
    }

    pub fn is_direct(&self) -> bool {
        self.direct.load(Relaxed)
    }

    fn set_lane(&self, lane: Arc<Lane>) {
        *self.lane.lock().unwrap_or_else(PoisonError::into_inner) = Some(lane);
    }

    fn lane(&self, attempt: u32) -> Option<Arc<Lane>> {
        let lane = self.lane.lock().unwrap_or_else(PoisonError::into_inner);
        lane.clone().filter(|lane| lane.attempt == attempt)
    }

    fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    pub fn tell(&self, news: News) {
        let _ = self.news.send(news);
    }
}

/// The sending side: over the channel while there is one, else over the iroh stream.
pub struct Outbound {
    stream: SendStream,
    lane: Option<Arc<Lane>>,
    shared: Arc<Shared>,
    stall: Duration,
}

impl Outbound {
    pub fn new(stream: SendStream, shared: Arc<Shared>, stall: Duration) -> Self {
        Self { stream, lane: None, shared, stall }
    }

    pub async fn write(&mut self, frame: &[u8]) -> Result<(), WireError> {
        match &self.lane {
            // If the channel dies, the lane keeps the bytes for `back`.
            Some(lane) => lane.write(frame, self.stall).await,
            None => wire::write(&mut self.stream, frame, self.stall).await?,
        }
        Ok(())
    }

    pub async fn obey(&mut self, order: Order) -> Result<(), WireError> {
        match order {
            Order::Say(signal) => self.say(&signal).await,
            Order::Use(lane) => {
                if self.lane.is_some() {
                    self.back().await?;
                }
                self.say(&Signal::Start(lane.attempt)).await?;
                self.lane = Some(lane);
                self.shared.direct.store(true, Relaxed);
                Ok(())
            }
        }
    }

    async fn say(&mut self, signal: &Signal) -> Result<(), WireError> {
        wire::write(&mut self.stream, &signal.encode(), self.stall).await
    }

    /// Returns when the channel in use died. Never, if none is in use.
    pub async fn died(&self) {
        match &self.lane {
            Some(lane) => lane.died().await,
            None => std::future::pending().await,
        }
    }

    /// Goes on over the iroh stream, first with what the peer did not confirm.
    pub async fn back(&mut self) -> Result<(), WireError> {
        let Some(lane) = self.lane.take() else { return Ok(()) };
        self.shared.direct.store(false, Relaxed);
        self.shared.tell(News::Lost(lane.attempt));
        let (mut place, pieces) = lane.rest();
        for piece in pieces {
            let next = place + piece.len() as u64;
            self.say(&Signal::Rest(place, piece)).await?;
            place = next;
        }
        self.say(&Signal::Back).await
    }
}

/// The receiving side, from `Start` to `Back`.
#[derive(Default)]
pub struct Inbound {
    /// `None` if this side gave up on the attempt already. Then all of it comes as `Rest`.
    lane: Option<Arc<Lane>>,
    /// How many bytes of the peer are here, over the channel or as `Rest`.
    place: u64,
    bytes: VecDeque<u8>,
    ended: bool,
}

impl Inbound {
    pub fn new(attempt: u32, shared: &Shared) -> Self {
        let lane = shared.lane(attempt);
        if let Some(lane) = &lane {
            lane.start_reading();
        }
        Self { lane, ..Self::default() }
    }

    /// Whether everything after this is on the iroh stream.
    pub fn is_over(&self) -> bool {
        self.ended && self.bytes.is_empty()
    }

    /// The next whole frame that is here.
    pub fn frame(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        let header: Vec<u8> = self.bytes.iter().take(4).copied().collect();
        let len = <[u8; 4]>::try_from(header).map(|h| u32::from_be_bytes(h) as usize);
        match len {
            Ok(len) if len > MAX_FRAME => Err(WireError::Broken),
            Ok(len) if self.bytes.len() >= 4 + len => {
                self.bytes.drain(..4);
                Ok(Some(self.bytes.drain(..len).collect()))
            }
            // The peer goes back only between two frames.
            _ if self.ended && !self.bytes.is_empty() => Err(WireError::Broken),
            _ => Ok(None),
        }
    }

    /// Waits for bytes of the channel. Dropping the future loses nothing.
    pub async fn read(&self) -> Vec<u8> {
        match &self.lane {
            Some(lane) => lane.read().await,
            None => std::future::pending().await,
        }
    }

    pub fn push(&mut self, piece: &[u8]) {
        self.place += piece.len() as u64;
        self.bytes.extend(piece);
    }

    /// `signal` came over the iroh stream.
    pub fn rest(&mut self, signal: Signal) -> Result<(), WireError> {
        // The channel is over. What arrived over it comes before what is repeated.
        if let Some(lane) = self.lane.take() {
            for piece in lane.take_all() {
                self.push(&piece);
            }
        }
        match signal {
            Signal::Rest(place, bytes) => {
                let known = self.place.checked_sub(place).ok_or(WireError::Broken)?;
                let known = usize::try_from(known).unwrap_or(usize::MAX).min(bytes.len());
                self.push(&bytes[known..]);
            }
            _ => self.ended = true,
        }
        Ok(())
    }
}

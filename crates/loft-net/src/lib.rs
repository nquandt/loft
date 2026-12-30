//! Connections between devices. One iroh endpoint moves messages and proves which device is at
//! the other end. It does not decide who may see a room: the caller does, with `Peer`.
//!
//! All connections, dialed or accepted, arrive as `Event::Connected`. Between two devices there
//! is at most one at a time.
//!
//! On native targets, `Net::start` and all async methods need a tokio runtime with time and I/O.

mod connection;
// Without WebRTC, a program never uses the half of it that a channel drives.
#[cfg_attr(not(any(test, feature = "webrtc", target_arch = "wasm32")), allow(dead_code))]
mod direct;
mod hello;
mod hub;
mod keep;
mod message;
mod net;
mod wire;

pub use connection::{Connection, ConnectionId, Reason, Route, SendError, Sender};
pub use hello::{ALPN, Peer};
pub use hub::{Hub, Incoming};
pub use message::*;
pub use net::{Address, Config, ConnectError, Event, Events, Limits, Net, Relays, StartError};

use std::fmt;

use serde::{Deserialize, Serialize};

/// The public key of an iroh endpoint. It is where a device can be reached, not who it is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ConnectionKey(pub [u8; 32]);

impl fmt::Debug for ConnectionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, ..] = self.0;
        write!(f, "ConnectionKey({a:02x}{b:02x}{c:02x}{d:02x})")
    }
}

/// The secret half of a `ConnectionKey`.
#[derive(Clone)]
pub struct ConnectionSecret(iroh::SecretKey);

impl ConnectionSecret {
    /// `seed` must be random.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(iroh::SecretKey::from_bytes(&seed))
    }

    pub fn public(&self) -> ConnectionKey {
        ConnectionKey(*self.0.public().as_bytes())
    }
}

impl fmt::Debug for ConnectionSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConnectionSecret(hidden)")
    }
}

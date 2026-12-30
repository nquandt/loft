//! Ways to get room keys to one device. Everything else is in `rules`.
use std::fmt::Debug;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::rules::{DeviceId, Fail};

#[cfg(feature = "hpke")]
pub mod sealed;
#[cfg(feature = "panda")]
pub mod session;

pub trait Carrier: Serialize + DeserializeOwned {
    /// What others need to know to reach this device.
    type Address: Clone + Debug + Serialize + DeserializeOwned;
    type Packet: Clone + Debug + Serialize + DeserializeOwned;
    /// Whether a device can address itself, so it can recover its own keys from the log.
    const CAN_SEND_TO_SELF: bool;

    fn new() -> Self;
    fn address(&self) -> Self::Address;
    /// `info` is a hash naming room, entry, sender and recipient. Opening must fail if it differs.
    fn send(
        &mut self,
        to: DeviceId,
        address: &Self::Address,
        info: &[u8; 32],
        plain: &[u8],
    ) -> Result<Self::Packet, Fail>;
    /// Must leave the state as it was when it fails.
    fn open(
        &mut self,
        from: DeviceId,
        info: &[u8; 32],
        packet: &Self::Packet,
    ) -> Result<Vec<u8>, Fail>;
    /// Makes a new address; packets to the old one still open until `forget_old`.
    fn refresh(&mut self);
    fn forget_old(&mut self);
    /// Starts afresh with one device, or with all.
    fn restart(&mut self, peer: Option<&DeviceId>);
    /// For the trial: the long-lived keys alone, as if stolen without any session state.
    fn long_lived_keys_only(&self) -> Self;
}

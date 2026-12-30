//! A native program without the feature `webrtc`, such as the attic. It talks to a web app over the
//! relay.

use std::sync::Arc;

use tokio::sync::mpsc;

use super::{Lane, Shared};

pub enum Rtc {}

impl Rtc {
    pub const WORKS: bool = false;
    pub const NATIVE: bool = true;

    pub fn new(_: Arc<Lane>, _: mpsc::UnboundedReceiver<Vec<u8>>, _: Arc<Shared>) -> Option<Self> {
        None
    }

    pub async fn offer(&self) -> Option<String> {
        None
    }

    pub async fn answer(&self, _: &str) -> Option<String> {
        None
    }

    pub async fn accept(&self, _: &str) -> Option<()> {
        None
    }

    pub async fn candidate(&self, _: &str) {}
}

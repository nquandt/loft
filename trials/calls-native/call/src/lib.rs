//! Calls between a native program and the web app of loft, with libWebRTC.
//!
//! [`call`] is the protocol of `crates/loft-web/web/call.js` from the native side. [`sound`] and
//! [`picture`] bring sound and pictures to it, from test signals or from real devices.

pub mod call;
pub mod feed;
mod no_ffmpeg;
pub mod picture;
pub mod sdp;
pub mod serve;
pub mod sound;

/// The clock that a browser on the same computer has too.
pub fn now_ms() -> f64 {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    time.unwrap_or_default().as_secs_f64() * 1000.0
}

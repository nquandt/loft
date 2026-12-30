//! Carries the packets of [`voice_engine`] between two people, in one of two ways.
//!
//! - [`webrtc`]: to a browser. Needs an offer and an answer over a channel that both trust.
//! - [`direct`]: to another desktop, as datagrams on the iroh connection that exists already.

pub mod direct;
pub mod impair;
pub mod webrtc;

use std::{future::Future, sync::Arc};

use anyhow::Result;
use tokio::sync::watch;
use voice_engine::{Audio, Outgoing};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Connected,
    /// The other side ended the call, or nothing came through any more.
    Ended,
}

/// Dropping it ends the call and closes the microphone.
pub struct Call {
    audio: Arc<Audio>,
    state: watch::Receiver<State>,
    /// Closing it tells the session to end.
    _end: watch::Sender<()>,
}

/// The session's side of a [`Call`].
struct Line {
    audio: Arc<Audio>,
    outgoing: Outgoing,
    state: watch::Sender<State>,
    end: watch::Receiver<()>,
}

impl Call {
    fn start<F>(sound: (Audio, Outgoing), session: impl FnOnce(Line) -> F) -> Self
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let audio = Arc::new(sound.0);
        let (state, watch_state) = watch::channel(State::Connecting);
        let (end, watch_end) = watch::channel(());
        let session = session(Line {
            audio: audio.clone(),
            outgoing: sound.1,
            state: state.clone(),
            end: watch_end,
        });
        tokio::spawn(async move {
            if let Err(err) = session.await {
                tracing::warn!("call failed: {err:#}");
            }
            state.send_replace(State::Ended);
        });
        Self { audio, state: watch_state, _end: end }
    }

    /// For mute, levels and statistics.
    pub fn audio(&self) -> &Audio {
        &self.audio
    }

    pub fn state(&self) -> State {
        *self.state.borrow()
    }

    /// Waits until the call reaches `state`. False if it ended before.
    pub async fn reaches(&self, state: State) -> bool {
        let mut watch = self.state.clone();
        let reached = watch.wait_for(|now| *now == state || *now == State::Ended).await;
        reached.is_ok_and(|now| *now == state)
    }
}

impl Line {
    /// Ends when the [`Call`] is dropped.
    async fn ended(end: &mut watch::Receiver<()>) {
        while end.changed().await.is_ok() {}
    }
}

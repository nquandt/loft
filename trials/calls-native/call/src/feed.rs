//! For tests in WebKit. There, any sound that a page makes or plays goes through the real
//! speaker, even at volume 0. So its microphone is a track that comes from here over a second
//! connection, and what it hears comes back over the same one.

use std::{sync::Mutex, time::Duration};

use anyhow::{Context, Result};
use libwebrtc::{
    media_stream_track::MediaStreamTrack,
    peer_connection::{AnswerOptions, IceGatheringState, PeerConnection},
    peer_connection_factory::{PeerConnectionFactory, RtcConfiguration},
    session_description::{SdpType, SessionDescription},
};

use crate::sound::{Devices, Log, Sound};

pub struct Feed {
    factory: PeerConnectionFactory,
    sound: Sound,
    connection: Mutex<Option<PeerConnection>>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            factory: Default::default(),
            sound: Sound::new(Devices::FakePage, false),
            connection: Default::default(),
        }
    }
}

impl Feed {
    /// Answers the offer of the page.
    pub async fn connect(&self, offer: &str) -> Result<String> {
        self.close();
        let pc = self.factory.create_peer_connection(RtcConfiguration::default())?;
        let ear = self.sound.clone();
        let runtime = tokio::runtime::Handle::current();
        pc.on_track(Some(Box::new(move |event| {
            if let MediaStreamTrack::Audio(track) = event.track {
                let _inside = runtime.enter();
                ear.hear(track);
            }
        })));
        pc.set_remote_description(SessionDescription::parse(offer, SdpType::Offer)?).await?;
        pc.add_track(self.sound.start(&self.factory)?.into(), &["feed"])?;
        let answer = pc.create_answer(AnswerOptions::default()).await?;
        pc.set_local_description(answer).await?;
        for _ in 0..100 {
            if pc.ice_gathering_state() == IceGatheringState::Complete {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let answer = pc.current_local_description().context("no answer")?.to_string();
        *self.connection.lock().expect("poisoned") = Some(pc);
        Ok(answer)
    }

    pub fn log(&self) -> Log {
        self.sound.log()
    }

    fn close(&self) {
        self.sound.stop();
        if let Some(pc) = self.connection.lock().expect("poisoned").take() {
            pc.close();
        }
    }
}

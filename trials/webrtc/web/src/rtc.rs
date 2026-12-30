//! Browser WebRTC driver: makes one SDP offer and pumps packets for one `Link`.

use std::{rc::Rc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use iroh::EndpointId;
use js_sys::{Array, ArrayBuffer, Uint8Array};
use n0_future::time::{Instant, sleep, timeout};
use tokio::sync::Notify;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelInit, RtcDataChannelState,
    RtcDataChannelType, RtcIceGatheringState, RtcIceServer, RtcIceTransportPolicy,
    RtcPeerConnection, RtcPeerConnectionState, RtcSdpType, RtcSessionDescriptionInit,
};
use webrtc_transport::{Hub, Link};

const GATHER: Duration = Duration::from_secs(2);
const OPEN: Duration = Duration::from_secs(15);
/// Keep the browser's queue short, because QUIC controls the rate.
const BUFFERED: u32 = 256 * 1024;

/// Closes the peer connection when dropped.
pub struct Session {
    pub pc: RtcPeerConnection,
    channel: RtcDataChannel,
    on_message: Option<Closure<dyn FnMut(MessageEvent)>>,
    on_state: Option<Closure<dyn FnMut()>>,
    _on_low: Closure<dyn FnMut()>,
    low: Rc<Notify>,
}

fn js(err: JsValue) -> anyhow::Error {
    anyhow!("{err:?}")
}

impl Session {
    pub fn new(ice_servers: &[String], no_candidates: bool) -> Result<Self> {
        let config = RtcConfiguration::new();
        let servers = Array::new();
        for url in ice_servers {
            let server = RtcIceServer::new();
            server.set_urls(&url.into());
            servers.push(&server);
        }
        config.set_ice_servers(&servers);
        if no_candidates {
            // "Relay only" with no TURN server leaves ICE nothing to try.
            config.set_ice_transport_policy(RtcIceTransportPolicy::Relay);
        }
        let pc = RtcPeerConnection::new_with_configuration(&config).map_err(js)?;
        let options = RtcDataChannelInit::new();
        options.set_ordered(false);
        options.set_max_retransmits(0);
        let channel = pc.create_data_channel_with_data_channel_dict("quic", &options);
        channel.set_binary_type(RtcDataChannelType::Arraybuffer);
        channel.set_buffered_amount_low_threshold(BUFFERED / 2);
        let low = Rc::new(Notify::new());
        let notify = low.clone();
        let on_low = Closure::new(move || notify.notify_one());
        channel.set_onbufferedamountlow(Some(on_low.as_ref().unchecked_ref()));
        Ok(Self { pc, channel, on_message: None, on_state: None, _on_low: on_low, low })
    }

    /// Returns the offer with the candidates found within [`GATHER`].
    pub async fn offer(&self) -> Result<String> {
        let offer = JsFuture::from(self.pc.create_offer()).await.map_err(js)?;
        let set = self.pc.set_local_description(offer.unchecked_ref());
        JsFuture::from(set).await.map_err(js)?;
        let started = Instant::now();
        while self.pc.ice_gathering_state() != RtcIceGatheringState::Complete
            && started.elapsed() < GATHER
        {
            sleep(Duration::from_millis(20)).await;
        }
        let local = self.pc.local_description().context("no offer")?;
        Ok(local.sdp())
    }

    /// Applies the answer, waits for the channel and connects it to the hub.
    pub async fn open(&mut self, answer: &str, hub: &Hub, peer: EndpointId) -> Result<()> {
        let description = RtcSessionDescriptionInit::new(RtcSdpType::Answer);
        description.set_sdp(answer);
        JsFuture::from(self.pc.set_remote_description(&description)).await.map_err(js)?;
        let started = Instant::now();
        while self.channel.ready_state() != RtcDataChannelState::Open {
            let failed = self.pc.connection_state() == RtcPeerConnectionState::Failed;
            if failed || started.elapsed() > OPEN {
                bail!("no direct path: peer connection is {:?}", self.pc.connection_state());
            }
            sleep(Duration::from_millis(20)).await;
        }

        // Only now, so an older channel works until this one opens.
        let link = Rc::new(hub.attach(peer));
        let inbound = link.clone();
        let on_message = Closure::new(move |event: MessageEvent| {
            if let Ok(buffer) = event.data().dyn_into::<ArrayBuffer>() {
                inbound.deliver(Bytes::from(Uint8Array::new(&buffer).to_vec()));
            }
        });
        self.channel.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        self.on_message = Some(on_message);

        let state_link = link.clone();
        let pc = self.pc.clone();
        let on_state = Closure::new(move || {
            state_link.set_up(pc.connection_state() == RtcPeerConnectionState::Connected);
        });
        self.pc.set_onconnectionstatechange(Some(on_state.as_ref().unchecked_ref()));
        self.on_state = Some(on_state);

        spawn_local(pump(self.channel.clone(), link, self.low.clone()));
        Ok(())
    }
}

/// Moves packets from iroh to the channel until the channel closes.
async fn pump(channel: RtcDataChannel, link: Rc<Link>, low: Rc<Notify>) {
    let open = || channel.ready_state() == RtcDataChannelState::Open;
    while open() {
        while channel.buffered_amount() > BUFFERED && open() {
            let _ = timeout(Duration::from_millis(100), low.notified()).await;
        }
        // The timeout lets the loop notice a closed channel when iroh is silent.
        let Ok(packet) = timeout(Duration::from_secs(1), link.next()).await else {
            continue;
        };
        let mut next = Some(packet);
        while let Some(packet) = next {
            if channel.send_with_u8_array(&packet).is_err() {
                break;
            }
            next = (channel.buffered_amount() <= BUFFERED).then(|| link.try_next()).flatten();
        }
    }
    link.set_up(false);
}

impl Drop for Session {
    fn drop(&mut self) {
        self.channel.set_onmessage(None);
        self.channel.set_onbufferedamountlow(None);
        self.pc.set_onconnectionstatechange(None);
        self.channel.close();
        self.pc.close();
    }
}

//! One WebRTC data channel of the browser.

use std::sync::Arc;

use js_sys::{Array, ArrayBuffer, JSON, Uint8Array};
use n0_future::{
    task::{self, AbortOnDropHandle},
    time::{Duration, sleep, timeout},
};
use tokio::sync::mpsc;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    MessageEvent, RtcConfiguration, RtcDataChannel, RtcDataChannelInit, RtcDataChannelType,
    RtcIceServer, RtcPeerConnection, RtcPeerConnectionIceEvent, RtcPeerConnectionState, RtcSdpType,
    RtcSessionDescriptionInit,
};

use super::{Lane, News, Shared};

/// It tells a device its own public address, and sees nothing else. Voice calls use the same one.
const STUN: &str = "stun:stun.cloudflare.com:3478";
/// How long only the addresses of the own network are tried. On one network, a check to the
/// public address breaks the socket of WebKit, and then no path works.
const LOCAL_FIRST: Duration = Duration::from_millis(800);
/// Nothing that the browser is asked for here takes long.
const BROWSER: Duration = Duration::from_secs(5);

/// Dropping it closes the channel.
pub struct Rtc {
    pc: RtcPeerConnection,
    channel: RtcDataChannel,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_open: Closure<dyn FnMut()>,
    _on_close: Closure<dyn FnMut()>,
    _on_state: Closure<dyn FnMut()>,
    _on_candidate: Closure<dyn FnMut(RtcPeerConnectionIceEvent)>,
    _sending: AbortOnDropHandle<()>,
}

impl Rtc {
    pub const WORKS: bool = true;
    pub const NATIVE: bool = false;

    /// `None` where the browser has no WebRTC, such as in a locked-down one.
    pub fn new(
        lane: Arc<Lane>,
        mut packets: mpsc::UnboundedReceiver<Vec<u8>>,
        shared: Arc<Shared>,
    ) -> Option<Self> {
        let number = lane.attempt;
        let server = RtcIceServer::new();
        server.set_urls(&STUN.into());
        let config = RtcConfiguration::new();
        config.set_ice_servers(&Array::of1(&server));
        let pc = RtcPeerConnection::new_with_configuration(&config).ok()?;
        // Both sides know the channel, so none has to wait for the other to announce it.
        let init = RtcDataChannelInit::new();
        init.set_negotiated(true);
        init.set_id(0);
        let channel = pc.create_data_channel_with_data_channel_dict("loft", &init);
        channel.set_binary_type(RtcDataChannelType::Arraybuffer);

        let on_message = Closure::new(move |event: MessageEvent| {
            if let Ok(buffer) = event.data().dyn_into::<ArrayBuffer>() {
                lane.arrived(&Uint8Array::new(&buffer).to_vec());
            }
        });
        channel.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        let news = shared.clone();
        let on_open = Closure::new(move || news.tell(News::Open(number)));
        channel.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        let news = shared.clone();
        let on_close = Closure::new(move || news.tell(News::Closed(number)));
        channel.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        let (news, watched) = (shared.clone(), pc.clone());
        let on_state = Closure::new(move || {
            use RtcPeerConnectionState::{Closed, Disconnected, Failed};
            // A path that is gone for a moment may come back, but the relay works now.
            if matches!(watched.connection_state(), Closed | Disconnected | Failed) {
                news.tell(News::Closed(number));
            }
        });
        pc.set_onconnectionstatechange(Some(on_state.as_ref().unchecked_ref()));
        let on_candidate = Closure::new(move |event: RtcPeerConnectionIceEvent| {
            let Some(candidate) = event.candidate() else { return };
            let is_local = candidate.candidate().contains(" typ host");
            let Ok(json) = JSON::stringify(&candidate) else { return };
            let news = News::Candidate(number, json.into());
            let shared = shared.clone();
            task::spawn(async move {
                if !is_local {
                    sleep(LOCAL_FIRST).await;
                }
                shared.tell(news);
            });
        });
        pc.set_onicecandidate(Some(on_candidate.as_ref().unchecked_ref()));

        let to = channel.clone();
        // The window of the lane keeps the queue of the browser short.
        let sending = task::spawn(async move {
            while let Some(packet) = packets.recv().await {
                if to.send_with_u8_array(&packet).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            pc,
            channel,
            _on_message: on_message,
            _on_open: on_open,
            _on_close: on_close,
            _on_state: on_state,
            _on_candidate: on_candidate,
            _sending: AbortOnDropHandle::new(sending),
        })
    }

    pub async fn offer(&self) -> Option<String> {
        self.describe(finish(self.pc.create_offer()).await?).await
    }

    pub async fn answer(&self, offer: &str) -> Option<String> {
        self.accept_as(RtcSdpType::Offer, offer).await?;
        self.describe(finish(self.pc.create_answer()).await?).await
    }

    pub async fn accept(&self, answer: &str) -> Option<()> {
        self.accept_as(RtcSdpType::Answer, answer).await
    }

    /// A candidate of a kind that this browser does not know is no reason to stop.
    pub async fn candidate(&self, json: &str) {
        let Ok(candidate) = JSON::parse(json) else { return };
        let candidate = candidate.unchecked_ref();
        let add = self.pc.add_ice_candidate_with_opt_rtc_ice_candidate_init(Some(candidate));
        finish(add).await;
    }

    async fn accept_as(&self, kind: RtcSdpType, sdp: &str) -> Option<()> {
        let description = RtcSessionDescriptionInit::new(kind);
        description.set_sdp(sdp);
        finish(self.pc.set_remote_description(&description)).await.map(|_| ())
    }

    async fn describe(&self, description: JsValue) -> Option<String> {
        finish(self.pc.set_local_description(description.unchecked_ref())).await?;
        Some(self.pc.local_description()?.sdp())
    }
}

async fn finish<T>(promise: js_sys::Promise<T>) -> Option<JsValue>
where
    JsValue: From<T>,
    T: wasm_bindgen::convert::FromWasmAbi + JsCast + 'static,
{
    timeout(BROWSER, JsFuture::from(promise)).await.ok()?.ok().map(JsValue::from)
}

impl Drop for Rtc {
    fn drop(&mut self) {
        self.channel.set_onmessage(None);
        self.channel.set_onopen(None);
        self.channel.set_onclose(None);
        self.pc.set_onconnectionstatechange(None);
        self.pc.set_onicecandidate(None);
        self.channel.close();
        self.pc.close();
    }
}

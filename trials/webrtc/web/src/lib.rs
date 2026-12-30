//! The browser side of the trial: one iroh endpoint and one peer.

mod rtc;

use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr,
    endpoint::{Connection, QuicTransportConfig, presets},
};
use n0_future::time::{Instant, sleep, timeout};
use serde_json::json;
use std::sync::atomic::Ordering::Relaxed;
use wasm_bindgen::prelude::*;
use webrtc_transport::{
    DirectFirst, Hub, Kind, PathKind, addr_of, allow, path_kind,
    wire::{self, APP_ALPN, PROBE_ALPN, Reply, Request},
};

#[wasm_bindgen(start)]
fn start() {
    console_error_panic_hook::set_once();
}

fn js_err(err: anyhow::Error) -> JsValue {
    JsError::new(&format!("{err:#}")).into()
}

#[wasm_bindgen]
pub struct Node {
    endpoint: Endpoint,
    hub: Hub,
    conn: Connection,
    own_relays: Vec<String>,
    rtc: Rc<RefCell<Option<rtc::Session>>>,
}

#[wasm_bindgen]
impl Node {
    /// Dials `peer` through `peer_relay`. `home_relays` is empty for the public relays.
    pub async fn connect(
        peer: String,
        peer_relay: String,
        home_relays: Vec<String>,
        own_relays: Vec<String>,
    ) -> Result<Node, JsValue> {
        connect(peer, peer_relay, home_relays, own_relays).await.map_err(js_err)
    }

    /// Opens a data channel and moves the live connection onto it.
    ///
    /// `ice_servers` holds STUN URLs. `no_candidates` makes a direct path impossible.
    pub async fn go_direct(
        &self,
        ice_servers: Vec<String>,
        no_candidates: bool,
    ) -> Result<String, JsValue> {
        self.upgrade(ice_servers, no_candidates).await.map_err(js_err)
    }

    /// The current `RTCPeerConnection`, for `getStats`.
    pub fn peer_connection(&self) -> Option<web_sys::RtcPeerConnection> {
        self.rtc.borrow().as_ref().map(|session| session.pc.clone())
    }

    pub fn status(&self) -> String {
        let socket = &self.endpoint.metrics().socket;
        let counters = self.hub.counters();
        let paths: Vec<_> = self
            .conn
            .paths()
            .iter()
            .map(|p| {
                let stats = p.stats();
                json!({
                    "to": format!("{:?}", p.remote_addr()).chars().take(60).collect::<String>(),
                    "selected": p.is_selected(),
                    "rtt_ms": p.rtt().as_secs_f64() * 1000.0,
                    "mtu": stats.current_mtu,
                    "lost": stats.lost_packets,
                })
            })
            .collect();
        json!({
            "id": self.endpoint.id().to_string(),
            "path": self.path(),
            "direct": self.path().is_direct(),
            "paths": paths,
            "closed": self.conn.close_reason().map(|r| r.to_string()),
            "relay_sent": socket.send_relay.get(),
            "relay_received": socket.recv_data_relay.get(),
            "webrtc_sent": counters.sent_bytes.load(Relaxed),
            "webrtc_received": counters.received_bytes.load(Relaxed),
            "webrtc_dropped_packets": counters.dropped_packets.load(Relaxed),
            "home": self.endpoint.addr().relay_urls().map(ToString::to_string).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// Sends one message and returns JSON with the reply and the time it took.
    pub async fn message(&self, text: String) -> Result<String, JsValue> {
        let started = Instant::now();
        let (reply, ..) = self.request(&Request::Message { text }).await.map_err(js_err)?;
        Ok(json!({
            "ms": started.elapsed().as_secs_f64() * 1000.0,
            "text": reply.text,
            "path": self.path(),
            "peer_path": reply.path,
        })
        .to_string())
    }

    /// Receives a file (or video) from the peer. The peer applies the relay rule.
    pub async fn download(&self, video: bool, size: f64) -> Result<String, JsValue> {
        self.get(kind(video), size as u64).await.map_err(js_err)
    }

    /// Sends a file (or video). `force` skips our own check, to test the peer's.
    pub async fn upload(&self, video: bool, size: f64, force: bool) -> Result<String, JsValue> {
        self.put(kind(video), size as u64, force).await.map_err(js_err)
    }

    pub async fn shutdown(self) {
        self.conn.close(0u32.into(), b"bye");
        self.rtc.borrow_mut().take();
        self.endpoint.close().await;
    }
}

fn kind(video: bool) -> Kind {
    if video { Kind::Video } else { Kind::File }
}

async fn connect(
    peer: String,
    peer_relay: String,
    home_relays: Vec<String>,
    own_relays: Vec<String>,
) -> Result<Node> {
    let peer: EndpointId = peer.parse()?;
    let peer_relay: RelayUrl = peer_relay.parse()?;
    let mode = if home_relays.is_empty() {
        RelayMode::Default
    } else {
        let urls: Result<Vec<RelayUrl>, _> = home_relays.iter().map(|url| url.parse()).collect();
        RelayMode::custom(urls?)
    };
    let own_relays = own_relays
        .iter()
        .map(|url| Ok(url.parse::<RelayUrl>()?.to_string()))
        .collect::<Result<_>>()?;
    let key = SecretKey::generate();
    let hub = Hub::new(key.public());
    let quic = QuicTransportConfig::builder()
        .default_path_keep_alive_interval(Duration::from_secs(2))
        .default_path_max_idle_timeout(Duration::from_secs(7))
        .build();
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(mode)
        .transport_config(quic)
        .add_custom_transport(Arc::new(hub.clone()))
        .path_selector(Arc::new(DirectFirst))
        .bind()
        .await?;
    let addr = EndpointAddr::new(peer).with_relay_url(peer_relay);
    let conn = timeout(Duration::from_secs(20), endpoint.connect(addr, APP_ALPN))
        .await
        .context("no answer through the relay")??;
    Ok(Node { endpoint, hub, conn, own_relays, rtc: Rc::default() })
}

impl Node {
    fn path(&self) -> PathKind {
        path_kind(&self.conn, &self.hub)
    }

    async fn request(
        &self,
        request: &Request,
    ) -> Result<(Reply, iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let (mut send, mut recv) = self.conn.open_bi().await?;
        wire::write_line(&mut send, request).await?;
        let reply = wire::read_line(&mut recv).await?;
        Ok((reply, send, recv))
    }

    async fn upgrade(&self, ice_servers: Vec<String>, no_candidates: bool) -> Result<String> {
        let started = Instant::now();
        let mut session = rtc::Session::new(&ice_servers, no_candidates)?;
        let offer = session.offer().await?;
        let gathered = started.elapsed();
        let (reply, ..) = self.request(&Request::Offer { sdp: offer }).await?;
        let answered = started.elapsed();
        let peer = self.conn.remote_id();
        session.open(&reply.text, &self.hub, peer).await?;
        let opened = started.elapsed();
        // This also closes the old channel, if any.
        *self.rtc.borrow_mut() = Some(session);

        // The probe opens the path on this connection too. See `DirectFirst`.
        let custom = EndpointAddr::from_parts(peer, [TransportAddr::Custom(addr_of(peer))]);
        for probe in 1..=5 {
            let dial = self.endpoint.connect(custom.clone(), PROBE_ALPN);
            let conn = timeout(Duration::from_secs(5), dial).await;
            for _ in 0..40 {
                if self.path() == PathKind::WebRtc {
                    let ms = |d: Duration| d.as_millis() as u64;
                    return Ok(json!({
                        "gathered_ms": ms(gathered),
                        "answered_ms": ms(answered),
                        "channel_open_ms": ms(opened),
                        "direct_ms": ms(started.elapsed()),
                        "probes": probe,
                    })
                    .to_string());
                }
                sleep(Duration::from_millis(25)).await;
            }
            if let Ok(Ok(conn)) = conn {
                conn.close(0u32.into(), b"probe");
            }
        }
        anyhow::bail!("the channel opened but QUIC did not move onto it")
    }

    async fn get(&self, kind: Kind, size: u64) -> Result<String> {
        let started = Instant::now();
        let (reply, _send, mut recv) = self.request(&Request::Get { kind, size }).await?;
        let bytes = match reply.refused {
            None => wire::receive_bulk(&mut recv).await?,
            Some(_) => 0,
        };
        Ok(report(bytes, started, reply.refused))
    }

    async fn put(&self, kind: Kind, size: u64, force: bool) -> Result<String> {
        let started = Instant::now();
        if !force && let Err(reason) = allow(kind, size, &self.path(), &self.own_relays) {
            return Ok(report(0, started, Some(format!("own check: {reason}"))));
        }
        let (reply, mut send, mut recv) = self.request(&Request::Put { kind, size }).await?;
        if reply.refused.is_some() {
            return Ok(report(0, started, reply.refused));
        }
        wire::send_bulk(&mut send, &self.conn, &self.hub, kind, size, &self.own_relays).await?;
        let done: Reply = wire::read_line(&mut recv).await?;
        Ok(report(done.text.parse()?, started, None))
    }
}

fn report(bytes: u64, started: Instant, refused: Option<String>) -> String {
    let seconds = started.elapsed().as_secs_f64();
    json!({
        "bytes": bytes,
        "ms": seconds * 1000.0,
        "mbit_per_s": bytes as f64 * 8.0 / 1e6 / seconds,
        "refused": refused,
    })
    .to_string()
}

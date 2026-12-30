//! Voice frames between two pages as iroh datagrams. A browser has no UDP, so this always goes
//! over a relay. It stands in for the connection that loft already has.

use std::{cell::RefCell, rc::Rc, time::Duration};

use anyhow::{Context, Result};
use bytes::Bytes;
use iroh::{
    Endpoint, EndpointAddr, RelayMode, RelayUrl,
    endpoint::{Connection, QuicTransportConfig, presets},
};
use js_sys::{Function, Uint8Array};
use n0_future::time::timeout;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;

const ALPN: &[u8] = b"voice-trial/0";

#[wasm_bindgen(start)]
fn start() {
    console_error_panic_hook::set_once();
}

#[wasm_bindgen]
pub struct Pipe {
    endpoint: Endpoint,
    /// The newest one, because a page that reloads dials again.
    current: Rc<RefCell<Option<Connection>>>,
    on_frame: Function,
}

#[wasm_bindgen]
impl Pipe {
    /// Without `relays` it uses the public relays of iroh. `on_frame` gets each frame.
    pub async fn open(relays: Vec<String>, on_frame: Function) -> Result<Pipe, JsError> {
        open(relays, on_frame).await.map_err(|error| JsError::new(&format!("{error:#}")))
    }

    pub fn id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub fn relay(&self) -> Option<String> {
        self.endpoint.addr().relay_urls().next().map(ToString::to_string)
    }

    pub async fn dial(&self, id: String, relay: String) -> Result<(), JsError> {
        self.connect(&id, &relay).await.map_err(|error| JsError::new(&format!("{error:#}")))
    }

    /// False if there is no connection or no room. A late voice frame is worth nothing, so
    /// nobody waits for either.
    pub fn send(&self, frame: Vec<u8>) -> bool {
        let current = self.current.borrow();
        current.as_ref().is_some_and(|it| it.send_datagram(Bytes::from(frame)).is_ok())
    }

    /// Round trip over the relay, in ms.
    pub fn round_trip(&self) -> Option<f64> {
        let current = self.current.borrow();
        let paths = current.as_ref()?.paths();
        paths.iter().find(|path| path.is_selected()).map(|path| path.rtt().as_secs_f64() * 1000.0)
    }
}

/// The names of the public relays end in a dot. Safari refuses such a name in a WebSocket URL.
fn public_relays() -> Vec<RelayUrl> {
    let relays: Vec<RelayUrl> = iroh::defaults::prod::default_relay_map().urls();
    let without_dot = |relay: &RelayUrl| relay.as_str().replacen("./", "/", 1).parse().ok();
    relays.iter().filter_map(without_dot).collect()
}

async fn open(relays: Vec<String>, on_frame: Function) -> Result<Pipe> {
    let relays = if relays.is_empty() {
        public_relays()
    } else {
        relays.iter().map(|url| url.parse()).collect::<Result<_, _>>()?
    };
    let transport = QuicTransportConfig::builder()
        .default_path_keep_alive_interval(Duration::from_secs(2))
        .build();
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::custom(relays))
        .transport_config(transport)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await?;
    timeout(Duration::from_secs(15), endpoint.online()).await.context("no relay answers")?;

    let pipe = Pipe { endpoint, current: Rc::default(), on_frame };
    let (endpoint, current, on_frame) =
        (pipe.endpoint.clone(), pipe.current.clone(), pipe.on_frame.clone());
    spawn_local(async move {
        while let Some(incoming) = endpoint.accept().await {
            // The trial takes anyone who knows the id. loft checks who it is in its Hello.
            if let Ok(connection) = incoming.await {
                read(connection, &current, on_frame.clone());
            }
        }
    });
    Ok(pipe)
}

impl Pipe {
    async fn connect(&self, id: &str, relay: &str) -> Result<()> {
        let peer = EndpointAddr::new(id.parse()?).with_relay_url(relay.parse()?);
        let dial = self.endpoint.connect(peer, ALPN);
        let connection = timeout(Duration::from_secs(20), dial).await.context("no answer")??;
        read(connection, &self.current, self.on_frame.clone());
        Ok(())
    }
}

fn read(connection: Connection, current: &RefCell<Option<Connection>>, on_frame: Function) {
    if let Some(old) = current.replace(Some(connection.clone())) {
        old.close(0u32.into(), b"replaced");
    }
    spawn_local(async move {
        while let Ok(frame) = connection.read_datagram().await {
            on_frame.call1(&JsValue::NULL, &Uint8Array::from(&frame[..])).ok();
        }
    });
}

//! Starts the real client on this page.

use std::sync::Arc;

use data_encoding::HEXLOWER_PERMISSIVE;
use loft_client::{Config, Handle, Snapshot, Stage, channel};
use loft_net::{ConnectionKey, Relays};
use loft_store::Store;

const SITE: Option<&str> = option_env!("LOFT_SITE");
/// The public connection key of the attic for people who have none of their own.
const ATTIC: Option<&str> = option_env!("LOFT_ATTIC");

/// Only the tab that holds the lock may call this. `relay` is for tests on one computer.
pub fn start(relay: Option<String>) -> Handle {
    let (handle, worker) = channel();
    let config = Config {
        site: SITE.unwrap_or("https://loft.femur.dev").into(),
        attic: ATTIC.map(|key| {
            let key = HEXLOWER_PERMISSIVE.decode(key.as_bytes()).ok();
            key.and_then(|key| key.try_into().ok())
                .map(ConnectionKey)
                .expect("LOFT_ATTIC has 64 hex characters")
        }),
    };
    let relays = relay.map_or(Relays::Public, |url| Relays::Custom(vec![url]));
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(why) = loft_client::run(|| Store::open("loft"), config, relays, worker).await {
            log::warn!("the client stopped: {why}");
        }
    });
    handle
}

/// Another tab is loft. `host.js` reloads this page when that tab is gone.
pub fn elsewhere() -> Handle {
    let (handle, worker) = channel();
    let snapshot = Snapshot { stage: Stage::OpenElsewhere, ..Snapshot::default() };
    worker.snapshots.send_replace(Arc::new(snapshot));
    handle
}

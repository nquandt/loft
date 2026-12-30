//! Starts the real client on this page.

use std::sync::Arc;

use loft_client::{Config, Handle, Part, Snapshot, Stage, channel};
use loft_net::Relays;
use loft_store::Store;

const SITE: Option<&str> = option_env!("LOFT_SITE");

/// Only the tab that holds the lock may call this. `relay` is for tests on one computer.
pub fn start(relay: Option<String>) -> Handle {
    let (handle, worker) = channel();
    let config = Config { site: SITE.unwrap_or("https://loft.femur.dev").into(), calls: true };
    let relays = relay.map_or(Relays::Public, |url| Relays::Custom(vec![url]));
    wasm_bindgen_futures::spawn_local(async move {
        let open = |part| match part {
            Part::Log => Store::open("loft"),
            Part::Files => Store::open("loft-files"),
        };
        if let Err(why) = loft_client::run(open, config, relays, worker).await {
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

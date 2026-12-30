use std::fmt;
use std::sync::Arc;

use loft_net::{Hub, Incoming, Limits, Relays};
use loft_store::{Batch, Error as StoreError, Store};
use n0_future::time::{self, Duration, SystemTime};

use crate::api::{CallEvent, Command, Snapshot, Stage, Worker};
use crate::core::{Config, Core, Effects};

/// Why the client stopped, in words for the person.
#[derive(Debug)]
pub struct Failure(String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

/// How many waiting events are handled before the result is stored. One write for many
/// entries makes the first sync fast.
const TOGETHER: usize = 32;

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
}

/// Runs until the interface is gone or something fails for good. `open` opens the store, and
/// again if the browser closed it.
pub async fn run<F>(
    open: impl Fn() -> F,
    config: Config,
    relays: Relays,
    mut worker: Worker,
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    let result = loop {
        match work(&open, config.clone(), relays.clone(), &mut worker).await {
            Ok(End::StartOver) => {}
            Ok(End::Closed) => break Ok(()),
            Err(failure) => break Err(failure),
        }
    };
    if let Err(Failure(why)) = &result {
        let mut last = Snapshot::clone(&worker.snapshots.borrow());
        last.stage = Stage::Failed(why.clone());
        last.online = false;
        worker.snapshots.send_replace(Arc::new(last));
    }
    result
}

enum End {
    Closed,
    /// The store is empty now, and there are new keys to make.
    StartOver,
}

async fn work<F>(
    open: &impl Fn() -> F,
    config: Config,
    relays: Relays,
    worker: &mut Worker,
) -> Result<End, Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    let mut store = open().await.map_err(|e| explain(&e))?;
    let rows = store.load(b"").await.map_err(|e| explain(&e))?;
    let mut core = Core::load(rows, config, now_ms());
    let net = loft_net::Config {
        connection_key: core.connection_secret(),
        device_key: core.device_key(),
        relays,
        limits: Limits::default(),
    };
    let mut wanted = core.wanted();
    settle(open, &mut store, &mut core, None, worker).await?;
    let mut hub =
        Hub::start(net).await.map_err(|e| Failure(format!("loft cannot use the network. {e}")))?;
    hub.keep_connected(wanted.iter().copied().map(Into::into));
    let mut clock = time::interval(Duration::from_secs(1));
    clock.set_missed_tick_behavior(time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            command = worker.commands.recv() => {
                if let Some(Command::Voice(frame)) = command {
                    if let Some(device) = core.voice_to(&frame) {
                        hub.send_voice(device, &frame);
                    }
                    continue;
                }
                let Some(command) = command else {
                    hub.close().await;
                    return Ok(End::Closed);
                };
                if command == Command::StartOver {
                    let rows = store.load(b"").await.map_err(|e| explain(&e))?;
                    let keys: Vec<_> = rows.into_iter().map(|(key, _)| key).collect();
                    save(open, &mut store, &[], &keys).await?;
                    hub.close().await;
                    return Ok(End::StartOver);
                }
                if command == Command::Wake {
                    hub.net().wake();
                }
                core.command(command, now_ms());
            }
            incoming = hub.next() => {
                let Some(incoming) = incoming else { return Err(Failure("The network stopped.".into())) };
                // Fifty times a second, and nothing to store or show.
                if let Incoming::Voice(from, frame) = incoming {
                    if core.hears(from, &frame) {
                        let _ = worker.calls.send(CallEvent::Voice(frame));
                    }
                    continue;
                }
                handle(&mut core, incoming);
                for _ in 1..TOGETHER {
                    // Only what is here already.
                    let Some(Some(incoming)) = n0_future::future::poll_once(hub.next()).await else { break };
                    match incoming {
                        Incoming::Voice(from, frame) if core.hears(from, &frame) => {
                            let _ = worker.calls.send(CallEvent::Voice(frame));
                        }
                        incoming => handle(&mut core, incoming),
                    }
                }
            }
            _ = clock.tick() => {
                core.routes(hub.routes());
                core.tick(now_ms());
            }
        }
        settle(open, &mut store, &mut core, Some(&hub), worker).await?;
        hub.allow_direct(core.may_be_direct());
        let now_wanted = core.wanted();
        if now_wanted != wanted {
            wanted = now_wanted;
            hub.keep_connected(wanted.iter().copied().map(Into::into));
        }
    }
}

fn handle(core: &mut Core, incoming: Incoming) {
    match incoming {
        Incoming::Connected(peer) => core.connected(peer, now_ms()),
        Incoming::Disconnected(device) => core.disconnected(device),
        Incoming::Message(device, message) => core.message(device, message, now_ms()),
        // Of no call.
        Incoming::Voice(..) => {}
    }
}

/// Stores, then sends, then shows.
async fn settle<F>(
    open: &impl Fn() -> F,
    store: &mut Store,
    core: &mut Core,
    hub: Option<&Hub>,
    worker: &Worker,
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    // First, because it also writes the rows for the service worker.
    let snapshot = core.snapshot();
    let Effects { puts, deletes, sends, calls } = core.take_effects();
    if !puts.is_empty() || !deletes.is_empty() {
        save(open, store, &puts, &deletes).await?;
    }
    if let Some(hub) = hub {
        for (to, message) in sends {
            hub.send(to, message);
        }
    }
    for event in calls {
        let _ = worker.calls.send(event);
    }
    worker.snapshots.send_if_modified(|shown| {
        let changed = **shown != snapshot;
        if changed {
            *shown = Arc::new(snapshot);
        }
        changed
    });
    Ok(())
}

async fn save<F>(
    open: &impl Fn() -> F,
    store: &mut Store,
    puts: &[(Vec<u8>, Vec<u8>)],
    deletes: &[Vec<u8>],
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    for attempt in 0.. {
        let mut batch = Batch::new();
        for (key, value) in puts {
            batch.put(key.clone(), value.clone());
        }
        for key in deletes {
            batch.delete(key.clone());
        }
        let Err(error) = store.commit(batch).await else { return Ok(()) };
        // Phones close the database of an app in the background. The same batch may be written
        // twice without harm.
        if attempt >= 5 || !matches!(error, StoreError::Closed | StoreError::Io(_)) {
            return Err(explain(&error));
        }
        time::sleep(Duration::from_millis(200 << attempt)).await;
        if let Ok(new) = open().await {
            if new.created() {
                return Err(Failure("The browser removed the data of loft on this device.".into()));
            }
            *store = new;
        }
    }
    Ok(())
}

fn explain(error: &StoreError) -> Failure {
    let text = match error {
        StoreError::Full => {
            "There is no space left on this device. Free some space and start loft again."
        }
        StoreError::InUse => "loft is already open.",
        StoreError::Blocked => "loft is open in another tab. Close it and start again.",
        StoreError::NewerVersion => "This data was written by a newer loft. Please update.",
        StoreError::KeyStore(_) => {
            "loft needs your permission to use the key store of this computer."
        }
        StoreError::KeyLost | StoreError::WrongKey => {
            "The key for the data on this device is gone. Add the device again with your 24 words."
        }
        StoreError::Unavailable(_) => {
            "This browser does not let loft store anything. A private window may be the reason."
        }
        _ => return Failure(format!("loft cannot use its storage: {error}")),
    };
    Failure(text.into())
}

use std::fmt;
use std::sync::Arc;

use loft_data::FileInfo;
use loft_files::chunk_key;
use loft_net::{Hub, Incoming, Limits, Message, Relays};
use loft_seal::FileKey;
use loft_store::{Batch, Error as StoreError, Store};
use n0_future::task;
use n0_future::time::{self, Duration, SystemTime};
use tokio::sync::mpsc;

use crate::api::{CallEvent, Command, SendingId, Snapshot, Stage, Worker};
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

/// loft keeps two stores. The log is loaded as a whole at each start; the files are not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Log,
    Files,
}

/// How many waiting events are handled before the result is stored. One write for many
/// entries makes the first sync fast.
const TOGETHER: usize = 32;

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
}

/// Runs until the interface is gone or something fails for good. `open` opens the store, and
/// again if the browser closed it. Without a store for files the rest still works.
pub async fn run<F>(
    open: impl Fn(Part) -> F,
    config: Config,
    relays: Relays,
    mut worker: Worker,
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    let mut removed = false;
    let result = loop {
        match work(&open, config.clone(), relays.clone(), &mut worker, removed).await {
            Ok(End::StartOver { removed: now }) => removed = now,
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
    /// `removed`: because the person removed this device on another one.
    StartOver {
        removed: bool,
    },
}

async fn work<F>(
    open: &impl Fn(Part) -> F,
    config: Config,
    relays: Relays,
    worker: &mut Worker,
    was_removed: bool,
) -> Result<End, Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    let mut store = open(Part::Log).await.map_err(|e| explain(&e))?;
    let rows = store.load(b"").await.map_err(|e| explain(&e))?;
    let mut core = Core::load(rows, config, now_ms());
    if was_removed {
        core.say_removed();
    }
    let mut files = Files { store: None, sources: Vec::new() };
    if let Ok(found) = open(Part::Files).await
        && let Ok(keys) = found.keys(b"").await
    {
        files.store = Some(Arc::new(found));
        core.load_files(keys, now_ms());
    }
    let net = loft_net::Config {
        connection_key: core.connection_secret(),
        device_key: core.device_key(),
        relays,
        limits: Limits::default(),
    };
    let mut wanted = core.wanted();
    settle(open, &mut store, &mut files, &mut core, None, worker).await?;
    if core.is_removed() {
        clear(open, &mut store, &mut files).await?;
        return Ok(End::StartOver { removed: true });
    }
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
                if matches!(command, Command::StartOver) {
                    clear(open, &mut store, &mut files).await?;
                    hub.close().await;
                    return Ok(End::StartOver { removed: false });
                }
                if matches!(command, Command::Wake) {
                    hub.net().wake();
                }
                match &command {
                    Command::SendFiles { files: new, .. } => {
                        let found = new.iter().filter_map(|f| Some((f.id, f.bytes.take()?)));
                        files.sources.extend(found);
                    }
                    Command::ReadFile { conversation, message, to } => {
                        if let Some(info) = core.whole_file(*conversation, message.0) {
                            files.read(info, to.clone());
                        }
                    }
                    _ => {}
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
                handle(&mut core, &hub, incoming);
                for _ in 1..TOGETHER {
                    // Only what is here already.
                    let Some(Some(incoming)) = n0_future::future::poll_once(hub.next()).await else { break };
                    match incoming {
                        Incoming::Voice(from, frame) if core.hears(from, &frame) => {
                            let _ = worker.calls.send(CallEvent::Voice(frame));
                        }
                        incoming => handle(&mut core, &hub, incoming),
                    }
                }
            }
            (id, bytes) = next_bytes(&mut files.sources, core.importing()) => {
                core.import(id, bytes.as_deref(), now_ms());
            }
            _ = clock.tick() => {
                core.routes(hub.routes());
                core.tick(now_ms());
            }
        }
        settle(open, &mut store, &mut files, &mut core, Some(&hub), worker).await?;
        if core.is_removed() {
            clear(open, &mut store, &mut files).await?;
            hub.close().await;
            return Ok(End::StartOver { removed: true });
        }
        hub.allow_direct(core.may_be_direct());
        let now_wanted = core.wanted();
        if now_wanted != wanted {
            wanted = now_wanted;
            hub.keep_connected(wanted.iter().copied().map(Into::into));
        }
    }
}

fn handle(core: &mut Core, hub: &Hub, incoming: Incoming) {
    if let Incoming::Message(_, Message::FileWant { .. } | Message::FileChunk { .. }) = incoming {
        // Whether it may go on depends on the way that is in use right now.
        core.routes(hub.routes());
    }
    match incoming {
        Incoming::Connected(peer) => core.connected(peer, now_ms()),
        Incoming::Disconnected(device) => core.disconnected(device),
        Incoming::Message(device, message) => core.message(device, message, now_ms()),
        // Of no call.
        Incoming::Voice(..) => {}
    }
}

/// The next bytes of the file that the person is sending. Waits forever if there is none.
async fn next_bytes(
    sources: &mut Vec<(SendingId, mpsc::Receiver<Vec<u8>>)>,
    importing: Option<(SendingId, bool)>,
) -> (SendingId, Option<Vec<u8>>) {
    match importing {
        Some((id, true)) => (id, None),
        Some((id, false)) => {
            // Those before it were cancelled.
            if let Some(at) = sources.iter().position(|(source, _)| *source == id) {
                sources.drain(..at);
            }
            match sources.first_mut().filter(|(source, _)| *source == id) {
                Some((_, bytes)) => (id, bytes.recv().await),
                None => (id, None),
            }
        }
        None => {
            sources.clear();
            std::future::pending().await
        }
    }
}

struct Files {
    store: Option<Arc<Store>>,
    /// Files that the person is sending, in the order in which they go.
    sources: Vec<(SendingId, mpsc::Receiver<Vec<u8>>)>,
}

impl Files {
    async fn commit<F>(&mut self, open: &impl Fn(Part) -> F, batch: Batch) -> Result<(), StoreError>
    where
        F: Future<Output = Result<Store, StoreError>>,
    {
        let Some(store) = &self.store else { return Err(StoreError::Closed) };
        let result = store.commit(batch.clone()).await;
        if !matches!(result, Err(StoreError::Closed | StoreError::Io(_))) {
            return result;
        }
        // Phones close the database of an app in the background.
        let store = Arc::new(open(Part::Files).await?);
        self.store = Some(store.clone());
        store.commit(batch).await
    }

    async fn chunk<F>(&mut self, open: &impl Fn(Part) -> F, key: &[u8]) -> Option<Vec<u8>>
    where
        F: Future<Output = Result<Store, StoreError>>,
    {
        let result = self.store.as_ref()?.get(key).await;
        if !matches!(result, Err(StoreError::Closed)) {
            return result.ok()?;
        }
        let store = Arc::new(open(Part::Files).await.ok()?);
        self.store = Some(store.clone());
        store.get(key).await.ok()?
    }

    /// In a task of its own, because whoever reads can be slow.
    fn read(&self, info: Arc<FileInfo>, to: mpsc::Sender<Vec<u8>>) {
        let Some(store) = self.store.clone() else { return };
        let (file, key) = (info.id(), FileKey::new(&info.key));
        task::spawn(async move {
            for chunk in 0..u32::try_from(info.chunks.len()).unwrap_or(0) {
                let sealed = store.get(&chunk_key(file, chunk)).await.ok().flatten();
                let Some(bytes) = sealed.and_then(|sealed| key.open(chunk, &sealed)) else { break };
                if to.send(bytes).await.is_err() {
                    break;
                }
            }
        });
    }

    async fn clear(&mut self) {
        let Some(store) = &self.store else { return };
        let mut batch = Batch::new();
        for key in store.keys(b"").await.unwrap_or_default() {
            batch.delete(key);
        }
        let _ = store.commit(batch).await;
    }
}

/// Removes everything that loft has on this device.
async fn clear<F>(
    open: &impl Fn(Part) -> F,
    store: &mut Store,
    files: &mut Files,
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    files.clear().await;
    let keys = store.keys(b"").await.map_err(|e| explain(&e))?;
    save(open, store, &[], &keys).await
}

/// Stores, then sends, then shows.
async fn settle<F>(
    open: &impl Fn(Part) -> F,
    store: &mut Store,
    files: &mut Files,
    core: &mut Core,
    hub: Option<&Hub>,
    worker: &Worker,
) -> Result<(), Failure>
where
    F: Future<Output = Result<Store, StoreError>>,
{
    // First, because it also writes the rows for the service worker.
    let snapshot = core.snapshot();
    let Effects { puts, deletes, mut sends, calls, file_puts, file_deletes, file_sends } =
        core.take_effects();
    if !file_puts.is_empty() {
        let mut batch = Batch::new();
        let mut keys = Vec::new();
        for (key, value) in file_puts {
            keys.push(key.clone());
            batch.put(key, value);
        }
        if let Err(error) = files.commit(open, batch).await {
            core.files_not_stored(&keys, error == StoreError::Full);
            sends.retain(|(_, message)| !matches!(message, Message::FileHave { .. }));
        }
    }
    if !puts.is_empty() || !deletes.is_empty() {
        save(open, store, &puts, &deletes).await?;
    }
    if let Some(hub) = hub {
        for (to, message) in sends {
            hub.send(to, message);
        }
        for send in file_sends {
            let (to, file, chunk) = (send.to, send.file, send.chunk);
            // Without an answer the other side asks someone else after a while.
            if let Some(data) = files.chunk(open, &chunk_key(file, chunk)).await {
                let message = Message::FileChunk { file, chunk, data };
                if send.only_direct {
                    hub.send_direct(to, message);
                } else {
                    hub.send(to, message);
                }
            }
        }
    }
    if !file_deletes.is_empty() {
        let mut batch = Batch::new();
        for key in file_deletes {
            batch.delete(key);
        }
        // What stays is removed at the next start.
        let _ = files.commit(open, batch).await;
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
    open: &impl Fn(Part) -> F,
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
        if let Ok(new) = open(Part::Log).await {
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
            "The key for the data on this device is gone. This device must be added again."
        }
        StoreError::Unavailable(_) => {
            "This browser does not let loft store anything. A private window may be the reason."
        }
        _ => return Failure(format!("loft cannot use its storage: {error}")),
    };
    Failure(text.into())
}

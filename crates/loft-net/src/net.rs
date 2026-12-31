use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, TransportAddr,
    endpoint::{self, QuicTransportConfig, Side, VarInt, presets},
};
use loft_data::{DeviceId, SecretKey};
use n0_future::{
    task::{self, AbortOnDropHandle},
    time::{Duration, Instant, sleep, timeout},
};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};

use crate::{
    ConnectionKey, ConnectionSecret, Peer,
    connection::{Connection, ConnectionId, Link, Reason, Sender},
    direct::{self, Allowed},
    hello::{self, ALPN, Instance},
    keep,
    wire::{self, Reader},
};

/// A silent connection is dead after this. A loss is seen after at most the sum of both,
/// because a keep-alive that is sent restarts the clock once.
const IDLE_MS: u32 = 10_000;
const KEEP_ALIVE: Duration = Duration::from_secs(4);
/// Address lookup, relay and the QUIC handshake. QUIC doubles the time between its own tries, so
/// after this a new attempt reaches a peer that has just started sooner than waiting does.
const DIAL: Duration = Duration::from_secs(10);
/// What a peer can send before the caller reads it.
const WINDOW: u32 = 512 * 1024;
/// Two devices that dial each other are usually done within this time of each other.
const CROSSING: Duration = Duration::from_secs(5);
/// How long a connection has to show life after `wake`.
const PROBE: Duration = Duration::from_secs(4);

#[derive(Debug)]
pub struct Config {
    pub connection_key: ConnectionSecret,
    pub device_key: SecretKey,
    pub relays: Relays,
    pub limits: Limits,
}

#[derive(Clone, Debug)]
pub enum Relays {
    /// The public relays of iroh. Its address lookup finds a peer by its connection key alone,
    /// and publishes the relay of this endpoint, but not its IP addresses.
    Public,
    /// These URLs only, without address lookup. Both sides need the same ones.
    Custom(Vec<String>),
    /// Direct addresses only.
    None,
}

#[derive(Clone, Debug)]
pub struct Limits {
    /// Accepted connections. The same number applies separately to dialed ones, so that
    /// strangers cannot take the places of the peers that the caller wants.
    pub connections: usize,
    /// Accepted connections that are not yet past the Hello.
    pub handshakes: usize,
    pub hello: Duration,
    /// How long a peer may take no data while something waits for it.
    pub stall: Duration,
    /// The first and the longest delay between two attempts of `Net::keep_connected`.
    pub retry: (Duration, Duration),
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 64,
            handshakes: 32,
            hello: Duration::from_secs(10),
            stall: Duration::from_secs(60),
            retry: (Duration::from_secs(1), Duration::from_secs(60)),
        }
    }
}

/// Where a device can be reached. With `Relays::Public`, the key alone is enough.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub connection_key: ConnectionKey,
    pub relays: Vec<String>,
    pub direct: Vec<SocketAddr>,
}

impl From<ConnectionKey> for Address {
    fn from(connection_key: ConnectionKey) -> Self {
        Self { connection_key, relays: Vec::new(), direct: Vec::new() }
    }
}

#[derive(Debug)]
pub enum StartError {
    BadRelay(String),
    /// Text for a log.
    Endpoint(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRelay(url) => write!(f, "not a relay URL: {url}"),
            Self::Endpoint(error) => write!(f, "cannot start the network: {error}"),
        }
    }
}

impl std::error::Error for StartError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// Not a valid key, a bad relay URL, or the key of this endpoint.
    BadAddress,
    /// No answer from there.
    Unreachable,
    /// The peer did not prove its device, or refused the connection.
    Refused,
    TooManyConnections,
    /// This endpoint is closed.
    Closed,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadAddress => "the address is not valid",
            Self::Unreachable => "the other side does not answer",
            Self::Refused => "the other side did not complete the Hello",
            Self::TooManyConnections => "too many connections",
            Self::Closed => "the network is closed",
        })
    }
}

impl std::error::Error for ConnectError {}

#[derive(Debug)]
pub enum Event {
    Connected(Connection),
    Disconnected { peer: Peer, id: ConnectionId, reason: Reason },
}

/// The events of one `Net`.
pub struct Events(mpsc::UnboundedReceiver<Queued>);

/// A connection keeps its place until its last event is taken. So a caller that does not read
/// events gets no new connections, and the queue cannot grow without limit.
struct Queued {
    event: Event,
    _place: Option<OwnedSemaphorePermit>,
}

impl Events {
    /// `None` after the `Net` is closed.
    pub async fn next(&mut self) -> Option<Event> {
        self.0.recv().await.map(|queued| queued.event)
    }
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Events")
    }
}

/// Dropping it closes all connections, but only `close` makes sure that the peers hear of it.
pub struct Net {
    inner: Arc<Inner>,
    wanted: watch::Sender<BTreeMap<ConnectionKey, Address>>,
    _tasks: [AbortOnDropHandle<()>; 2],
}

pub(crate) struct Inner {
    endpoint: Endpoint,
    me: ConnectionKey,
    device_key: SecretKey,
    instance: Instance,
    relays: Vec<RelayUrl>,
    pub limits: Limits,
    accepted: Arc<Semaphore>,
    dialed: Arc<Semaphore>,
    handshakes: Arc<Semaphore>,
    state: Mutex<State>,
    /// Changes when a connection comes or goes.
    pub changed: watch::Sender<()>,
    pub wake: watch::Sender<()>,
    allowed: watch::Sender<Allowed>,
}

struct State {
    current: HashMap<ConnectionKey, Current>,
    /// For connection ids, and for the order of choices.
    next: u64,
    /// `None` after closing.
    events: Option<mpsc::UnboundedSender<Queued>>,
}

struct Current {
    id: ConnectionId,
    peer: Peer,
    link: Link,
    instance: Instance,
    choice: u64,
    since: Instant,
    place: OwnedSemaphorePermit,
}

impl State {
    fn emit(&self, event: Event, place: Option<OwnedSemaphorePermit>) {
        if let Some(events) = &self.events {
            let _ = events.send(Queued { event, _place: place });
        }
    }

    fn end(&self, current: Current, reason: Reason) {
        current.link.close(reason);
        let event = Event::Disconnected { peer: current.peer, id: current.id, reason };
        self.emit(event, Some(current.place));
    }
}

/// Sent once after the Hellos, by the side with the smaller connection key, on the connection
/// that it keeps. If one side alone chooses, the two sides cannot choose differently.
#[derive(Serialize, Deserialize)]
struct Chosen {
    /// Grows with each choice. It puts choices in order that arrive on different connections.
    choice: u64,
}

enum Refusal {
    /// The peers have another connection.
    Duplicate,
    Failed,
}

impl Net {
    pub async fn start(config: Config) -> Result<(Self, Events), StartError> {
        let Config { connection_key, device_key, relays, limits } = config;
        let transport = QuicTransportConfig::builder()
            .max_idle_timeout(Some(VarInt::from_u32(IDLE_MS).into()))
            .keep_alive_interval(KEEP_ALIVE)
            .default_path_keep_alive_interval(KEEP_ALIVE)
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(0u32.into())
            .stream_receive_window(WINDOW.into())
            .receive_window(WINDOW.into())
            .send_window(WINDOW.into())
            // Datagrams only carry the probe of `wake`; nobody reads them.
            .datagram_receive_buffer_size(Some(VOICE_BUFFER))
            .build();
        let (builder, relays) = match relays {
            Relays::Public => {
                let mode = RelayMode::custom(public_relays());
                (Endpoint::builder(presets::N0).relay_mode(mode), Vec::new())
            }
            Relays::None => (Endpoint::builder(presets::Minimal), Vec::new()),
            Relays::Custom(urls) => {
                let urls = urls
                    .into_iter()
                    .map(|url| url.parse().map_err(|_| StartError::BadRelay(url)))
                    .collect::<Result<Vec<RelayUrl>, _>>()?;
                let builder = Endpoint::builder(presets::Minimal)
                    .relay_mode(RelayMode::custom(urls.iter().cloned()));
                (builder, urls)
            }
        };
        let endpoint = builder
            .secret_key(connection_key.0.clone())
            .alpns(vec![ALPN.to_vec()])
            .transport_config(transport)
            .bind()
            .await
            .map_err(|e| StartError::Endpoint(e.to_string()))?;
        let mut instance = Instance::default();
        getrandom::fill(&mut instance).map_err(|e| StartError::Endpoint(e.to_string()))?;

        let (events, receiver) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            endpoint,
            me: connection_key.public(),
            device_key,
            instance,
            relays,
            accepted: Arc::new(Semaphore::new(limits.connections)),
            dialed: Arc::new(Semaphore::new(limits.connections)),
            handshakes: Arc::new(Semaphore::new(limits.handshakes)),
            limits,
            state: Mutex::new(State { current: HashMap::new(), next: 0, events: Some(events) }),
            changed: watch::Sender::new(()),
            wake: watch::Sender::new(()),
            allowed: watch::Sender::default(),
        });
        let (wanted, receive_wanted) = watch::channel(BTreeMap::new());
        let tasks = [
            task::spawn(accept(inner.clone())),
            task::spawn(keep::supervise(inner.clone(), receive_wanted)),
        ];
        Ok((Self { inner, wanted, _tasks: tasks.map(AbortOnDropHandle::new) }, Events(receiver)))
    }

    pub fn connection_key(&self) -> ConnectionKey {
        self.inner.me
    }

    /// Where this endpoint can be reached now. With `Relays::Public`, peers need only the key.
    pub fn address(&self) -> Address {
        let address = self.inner.endpoint.addr();
        Address {
            connection_key: self.inner.me,
            relays: address.relay_urls().map(ToString::to_string).collect(),
            direct: address.ip_addrs().copied().collect(),
        }
    }

    /// Dials once, unless there is a connection already. The connection itself arrives as an
    /// event, like all others.
    pub async fn connect(&self, address: &Address) -> Result<Peer, ConnectError> {
        self.inner.dial(address).await
    }

    /// Dials these addresses until they are connected, and again after each loss. Each call
    /// replaces the whole set. An address that is no longer in it keeps its connection.
    pub fn keep_connected(&self, addresses: impl IntoIterator<Item = Address>) {
        let wanted = addresses.into_iter().map(|a| (a.connection_key, a)).collect();
        self.wanted.send_replace(wanted);
    }

    /// Lets this device and a web app open a direct path to each other while they are connected, if
    /// the device is one of these. That tells them the network addresses of this device, so it is
    /// for friends only. Each call replaces the whole set.
    pub fn allow_direct(&self, devices: BTreeSet<DeviceId>) {
        self.inner.allowed.send_if_modified(|allowed| {
            let changed = *allowed != devices;
            *allowed = devices;
            changed
        });
    }

    /// Call it when the app comes back to the front or the network changed. It ends all waiting
    /// between attempts, and tests within seconds whether the open connections still live.
    pub fn wake(&self) {
        self.inner.wake.send_replace(());
    }

    /// Ends all connections and tells the peers. The events end after the last `Disconnected`.
    pub async fn close(self) {
        self.inner.shut();
        self.inner.endpoint.close().await;
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.inner.shut();
    }
}

impl fmt::Debug for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Net").field("connection_key", &self.inner.me).finish_non_exhaustive()
    }
}

async fn accept(inner: Arc<Inner>) {
    while let Some(incoming) = inner.endpoint.accept().await {
        let handshake = inner.handshakes.clone().try_acquire_owned();
        let full = inner.accepted.available_permits() == 0;
        let handshake = match handshake {
            Ok(handshake) if !full => handshake,
            _ => {
                incoming.refuse();
                continue;
            }
        };
        let inner = inner.clone();
        task::spawn(async move {
            // One time limit for the QUIC handshake and the Hello.
            let greet = async {
                let Ok(conn) = incoming.await else { return };
                // Not sooner: a late packet of an attempt that was refused looks like a new one,
                // and would hold the place until the time limit.
                if let Ok(place) = inner.accepted.clone().try_acquire_owned() {
                    let _ = inner.greet(conn, place).await;
                }
            };
            let _ = timeout(inner.limits.hello, greet).await;
            drop(handshake);
        });
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing panics halfway through a change.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn peer(&self, key: ConnectionKey) -> Option<Peer> {
        self.state().current.get(&key).map(|c| c.peer)
    }

    pub async fn dial(self: &Arc<Self>, address: &Address) -> Result<Peer, ConnectError> {
        let key = address.connection_key;
        let target = self.target(address).ok_or(ConnectError::BadAddress)?;
        if let Some(peer) = self.peer(key) {
            return Ok(peer);
        }
        if self.state().events.is_none() {
            return Err(ConnectError::Closed);
        }
        let place = self.dialed.clone().try_acquire_owned();
        let place = place.map_err(|_| ConnectError::TooManyConnections)?;
        let mut changed = self.changed.subscribe();
        let conn = timeout(DIAL, self.endpoint.connect(target, ALPN)).await;
        let conn = conn.ok().and_then(Result::ok).ok_or(ConnectError::Unreachable)?;
        match timeout(self.limits.hello, self.greet(conn, place)).await {
            Ok(Ok(peer)) => Ok(peer),
            // The peer kept another connection between us, which is here or about to appear.
            Ok(Err(Refusal::Duplicate)) => {
                let appeared = changed.wait_for(|()| self.peer(key).is_some());
                let _ = timeout(CROSSING, appeared).await;
                self.peer(key).ok_or(ConnectError::Refused)
            }
            Ok(Err(Refusal::Failed)) | Err(_) => Err(ConnectError::Refused),
        }
    }

    fn target(&self, address: &Address) -> Option<EndpointAddr> {
        if address.connection_key == self.me {
            return None;
        }
        let id = EndpointId::from_bytes(&address.connection_key.0).ok()?;
        let relays = address.relays.iter().map(|url| url.parse());
        let mut relays: Vec<RelayUrl> = relays.collect::<Result<_, _>>().ok()?;
        if relays.is_empty() {
            // Without address lookup, the peer can only be at one of our own relays.
            relays.clone_from(&self.relays);
        }
        let relays = relays.into_iter().map(TransportAddr::Relay);
        let direct = address.direct.iter().copied().map(TransportAddr::Ip);
        Some(EndpointAddr::from_parts(id, relays.chain(direct)))
    }

    /// The Hellos, and the choice between two connections with one peer.
    async fn greet(
        self: &Arc<Self>,
        conn: endpoint::Connection,
        place: OwnedSemaphorePermit,
    ) -> Result<Peer, Refusal> {
        let link = Link::new(conn);
        let result = self.try_greet(&link, place).await;
        if let Err(refusal) = &result {
            link.close(match refusal {
                Refusal::Duplicate => Reason::Replaced,
                Refusal::Failed => Reason::Broken,
            });
        }
        result
    }

    async fn try_greet(
        self: &Arc<Self>,
        link: &Link,
        place: OwnedSemaphorePermit,
    ) -> Result<Peer, Refusal> {
        let conn = &link.conn;
        let refused = |_| match link.reason() {
            Reason::Replaced => Refusal::Duplicate,
            _ => Refusal::Failed,
        };
        let streams = match conn.side() {
            Side::Client => conn.open_bi().await,
            Side::Server => conn.accept_bi().await,
        };
        let (mut send, recv) = streams.map_err(|_| Refusal::Failed)?;
        let mut reader = Reader::new(recv);
        let me = (self.me, &self.device_key, self.instance);
        let hello = hello::exchange(conn, me, &mut send, &mut reader, self.limits.hello);
        let (peer, instance) = hello.await.map_err(refused)?;
        let theirs = if self.me < peer.connection_key {
            None
        } else {
            Some(reader.greeting::<Chosen>().await.map_err(refused)?.choice)
        };
        self.install(link, (peer, instance), theirs, (send, reader), place)
    }

    /// Makes this the only connection with the peer, or refuses it. `theirs` is the choice of
    /// the peer; `None` if this side chooses.
    fn install(
        self: &Arc<Self>,
        link: &Link,
        (peer, instance): (Peer, Instance),
        theirs: Option<u64>,
        (send, reader): (endpoint::SendStream, Reader),
        place: OwnedSemaphorePermit,
    ) -> Result<Peer, Refusal> {
        let key = peer.connection_key;
        let mut state = self.state();
        if state.events.is_none() {
            return Err(Refusal::Failed);
        }
        // From another start of the peer, the old connection is dead, whatever it looks like.
        let same = state.current.get(&key).filter(|old| old.instance == instance);
        let keep_old = same.is_some_and(|old| match theirs {
            Some(choice) => old.choice > choice,
            // Both sides dialed at once. If the old one is older than that, the peer has lost
            // it and we have not noticed, or the peer would not dial.
            None => old.since.elapsed() < CROSSING && old.link.conn.close_reason().is_none(),
        });
        if keep_old {
            return Err(Refusal::Duplicate);
        }
        if let Some(old) = state.current.remove(&key) {
            state.end(old, Reason::Replaced);
        }
        state.next += 1;
        let id = ConnectionId(state.next);
        let choice = theirs.unwrap_or(state.next);
        let first = theirs.is_none().then(|| wire::greeting_bytes(&Chosen { choice }));
        let (shared, orders, news) = direct::Shared::new();
        let sender =
            Sender::start(link.clone(), send, first, self.limits.stall, (shared.clone(), orders));
        let connection = Connection::new(id, peer, sender, reader);
        let since = Instant::now();
        let current = Current { id, peer, link: link.clone(), instance, choice, since, place };
        state.current.insert(key, current);
        state.emit(Event::Connected(connection), None);
        drop(state);
        self.changed.send_replace(());

        task::spawn(direct::negotiate(
            link.conn.clone(),
            peer.device,
            self.me < key,
            shared,
            news,
            (self.allowed.subscribe(), self.wake.subscribe()),
        ));
        let (inner, link) = (self.clone(), link.clone());
        task::spawn(async move {
            link.conn.closed().await;
            let mut state = inner.state();
            if state.current.get(&key).is_some_and(|c| c.id == id)
                && let Some(current) = state.current.remove(&key)
            {
                state.end(current, link.reason());
            }
            drop(state);
            inner.changed.send_replace(());
        });
        Ok(peer)
    }

    /// Closes the connections that show no life, sooner than the idle limit would.
    pub fn probe(&self) {
        let links: Vec<_> = self.state().current.values().map(|c| c.link.clone()).collect();
        for link in links {
            let received = link.conn.stats().udp_rx.datagrams;
            // QUIC itself acknowledges it, so an answer does not depend on the peer's caller.
            let _ = link.conn.send_datagram(vec![0].into());
            task::spawn(async move {
                sleep(PROBE).await;
                if link.conn.stats().udp_rx.datagrams == received {
                    link.close(Reason::Lost);
                }
            });
        }
    }

    pub async fn network_change(&self) {
        self.endpoint.network_change().await;
    }

    fn shut(&self) {
        let mut state = self.state();
        for (_, current) in std::mem::take(&mut state.current) {
            state.end(current, Reason::ClosedHere);
        }
        state.events = None;
    }
}

/// Voice that waits to be read, about a second of it. The oldest goes first.
const VOICE_BUFFER: usize = 16 * 1024;

/// The public relays of iroh, without the dot at the end of their host names. Safari refuses
/// their certificates with it. Every program must use the same form, because devices dial the
/// address that others publish.
fn public_relays() -> Vec<RelayUrl> {
    let relays: Vec<RelayUrl> = iroh::defaults::prod::default_relay_map().urls();
    relays
        .into_iter()
        .filter_map(|relay| relay.as_str().replacen("./", "/", 1).parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn public_relays_have_no_final_dot() {
        let relays = super::public_relays();
        assert!(!relays.is_empty());
        for relay in relays {
            assert!(relay.host_str().is_some_and(|host| !host.ends_with('.')), "{relay}");
        }
    }
}

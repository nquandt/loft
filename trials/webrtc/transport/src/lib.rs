//! Carries iroh's QUIC packets over WebRTC data channels.
//!
//! This crate knows nothing about SDP, ICE or browsers. A platform driver opens a
//! data channel, calls [`Hub::attach`], and moves packets between the channel and
//! the returned [`Link`]. QUIC still does encryption and peer authentication, so a
//! hostile channel can drop packets but cannot read or forge them.

mod policy;
mod selector;
pub mod wire;

use std::{
    collections::{HashMap, VecDeque},
    future::poll_fn,
    io,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, Waker},
};

use bytes::Bytes;
use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
};
use iroh::{EndpointId, TransportAddr, endpoint::Connection};
use iroh_base::CustomAddr;
use n0_watcher::Watchable;

pub use policy::{Kind, LIMIT_ON_PUBLIC_RELAY, allow};
pub use selector::DirectFirst;

/// Unregistered id, for this trial only. See TRANSPORTS.md in the iroh repository.
pub const TRANSPORT_ID: u64 = 0x5752_5443;

const INBOUND_PACKETS: usize = 4096;
const OUTBOUND_PACKETS: usize = 512;

/// The custom address of a peer. It is stable, so a new channel to the same peer
/// revives the same QUIC path address.
pub fn addr_of(id: EndpointId) -> CustomAddr {
    CustomAddr::from_parts(TRANSPORT_ID, id.as_bytes())
}

fn peer_of(addr: &CustomAddr) -> Option<EndpointId> {
    if addr.id() != TRANSPORT_ID {
        return None;
    }
    EndpointId::from_bytes(addr.data().try_into().ok()?).ok()
}

#[derive(Debug, Default)]
struct Outbound {
    packets: VecDeque<Bytes>,
    waker: Option<Waker>,
}

#[derive(Debug, Default)]
struct Slot {
    out: Mutex<Outbound>,
    /// False while ICE reports the channel as disconnected.
    up: AtomicBool,
}

#[derive(Debug, Default)]
struct Inbound {
    packets: VecDeque<(CustomAddr, Bytes)>,
    waker: Option<Waker>,
}

#[derive(Debug, Default)]
pub struct Counters {
    pub sent_bytes: AtomicU64,
    pub received_bytes: AtomicU64,
    pub dropped_packets: AtomicU64,
}

#[derive(Debug)]
struct Inner {
    me: CustomAddr,
    inbound: Mutex<Inbound>,
    links: Mutex<HashMap<EndpointId, Arc<Slot>>>,
    local: Watchable<Vec<CustomAddr>>,
    counters: Counters,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().expect("poisoned")
}

/// The iroh custom transport. Clone it: one copy for the endpoint, one for the driver.
#[derive(Debug, Clone)]
pub struct Hub(Arc<Inner>);

impl Hub {
    pub fn new(me: EndpointId) -> Self {
        Self(Arc::new(Inner {
            me: addr_of(me),
            inbound: Mutex::default(),
            links: Mutex::default(),
            // Empty on purpose: the address is useless without signalling, so it
            // must not be published by address lookup.
            local: Watchable::new(Vec::new()),
            counters: Counters::default(),
        }))
    }

    /// Registers an open data channel to `peer`, replacing any older one.
    ///
    /// The caller must have authenticated `peer`, for example by signalling over an
    /// iroh connection to it.
    pub fn attach(&self, peer: EndpointId) -> Link {
        let slot = Arc::new(Slot::default());
        slot.up.store(true, Relaxed);
        lock(&self.0.links).insert(peer, slot.clone());
        Link { hub: self.clone(), peer, slot }
    }

    pub fn is_up(&self, peer: EndpointId) -> bool {
        lock(&self.0.links).get(&peer).is_some_and(|slot| slot.up.load(Relaxed))
    }

    pub fn counters(&self) -> &Counters {
        &self.0.counters
    }
}

/// One attached data channel. Dropping it detaches the channel.
#[derive(Debug)]
pub struct Link {
    hub: Hub,
    peer: EndpointId,
    slot: Arc<Slot>,
}

impl Link {
    /// Hands a packet from the channel to iroh.
    pub fn deliver(&self, packet: Bytes) {
        let inner = &self.hub.0;
        inner.counters.received_bytes.fetch_add(packet.len() as u64, Relaxed);
        let mut inbound = lock(&inner.inbound);
        if inbound.packets.len() >= INBOUND_PACKETS {
            inner.counters.dropped_packets.fetch_add(1, Relaxed);
            return;
        }
        inbound.packets.push_back((addr_of(self.peer), packet));
        if let Some(waker) = inbound.waker.take() {
            waker.wake();
        }
    }

    pub fn try_next(&self) -> Option<Bytes> {
        lock(&self.slot.out).packets.pop_front()
    }

    /// Waits for the next packet that iroh wants to send on this channel.
    pub async fn next(&self) -> Bytes {
        poll_fn(|cx| {
            let mut out = lock(&self.slot.out);
            if let Some(packet) = out.packets.pop_front() {
                return Poll::Ready(packet);
            }
            out.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    pub fn set_up(&self, up: bool) {
        self.slot.up.store(up, Relaxed);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let mut links = lock(&self.hub.0.links);
        if links.get(&self.peer).is_some_and(|slot| Arc::ptr_eq(slot, &self.slot)) {
            links.remove(&self.peer);
        }
    }
}

impl CustomTransport for Hub {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        Ok(Box::new(self.clone()))
    }
}

impl CustomEndpoint for Hub {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.0.local.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(self.clone())
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let mut inbound = lock(&self.0.inbound);
        let mut filled = 0;
        while filled < bufs.len() {
            let Some((from, packet)) = inbound.packets.pop_front() else {
                break;
            };
            let Some(target) = bufs[filled].get_mut(..packet.len()) else {
                self.0.counters.dropped_packets.fetch_add(1, Relaxed);
                continue;
            };
            target.copy_from_slice(&packet);
            metas[filled].len = packet.len();
            metas[filled].stride = packet.len();
            infos[filled] = RecvInfo::new(from, Some(self.0.me.clone()));
            filled += 1;
        }
        if filled > 0 {
            return Poll::Ready(Ok(filled));
        }
        inbound.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl CustomSender for Hub {
    fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
        addr.id() == TRANSPORT_ID
    }

    /// Never returns `Pending`: iroh 1.7 drops such packets anyway, so a full queue
    /// counts as loss and QUIC slows down.
    fn poll_send(
        &self,
        _cx: &mut Context,
        dst: &CustomAddr,
        _src: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let slot = peer_of(dst).and_then(|peer| lock(&self.0.links).get(&peer).cloned());
        let Some(slot) = slot else {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        };
        let counters = &self.0.counters;
        let segment = transmit.segment_size.unwrap_or(transmit.contents.len());
        let mut out = lock(&slot.out);
        for packet in transmit.contents.chunks(segment.max(1)) {
            if out.packets.len() >= OUTBOUND_PACKETS {
                counters.dropped_packets.fetch_add(1, Relaxed);
                continue;
            }
            counters.sent_bytes.fetch_add(packet.len() as u64, Relaxed);
            out.packets.push_back(Bytes::copy_from_slice(packet));
        }
        if let Some(waker) = out.waker.take() {
            waker.wake();
        }
        Poll::Ready(Ok(()))
    }
}

/// What carries application data on a connection right now.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    /// iroh's own UDP path.
    Ip,
    /// A data channel whose ICE pair is not a TURN relay (this trial never uses TURN).
    WebRtc,
    /// Anything that is not proven direct, with the open relay paths. iroh does not
    /// say which of several backup relays carries data, so the list holds them all.
    Relay(Vec<String>),
}

impl PathKind {
    pub fn is_direct(&self) -> bool {
        !matches!(self, Self::Relay(_))
    }
}

/// Classifies a connection. It answers `Relay` whenever there is doubt.
pub fn path_kind(conn: &Connection, hub: &Hub) -> PathKind {
    let paths = conn.paths();
    let mut relays = Vec::new();
    for path in paths.iter() {
        match path.remote_addr() {
            TransportAddr::Relay(url) => relays.push(url.to_string()),
            TransportAddr::Ip(_) if path.is_selected() => return PathKind::Ip,
            TransportAddr::Custom(addr)
                if path.is_selected()
                    && addr.id() == TRANSPORT_ID
                    && hub.is_up(conn.remote_id()) =>
            {
                return PathKind::WebRtc;
            }
            _ => {}
        }
    }
    PathKind::Relay(relays)
}

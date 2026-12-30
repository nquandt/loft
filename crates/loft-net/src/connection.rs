use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use iroh::endpoint::{self, ConnectionError, SendStream};
use n0_future::{task, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::{
    Message, Peer,
    direct::{Inbound, News, Orders, Outbound, Shared, Signal},
    wire::{MAX_FRAME, Reader, WireError},
};

/// Tells apart two connections with the same peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub(crate) u64);

/// Why a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// This side closed it.
    ClosedHere,
    /// The other side closed it.
    ClosedThere,
    /// Nothing arrived for too long.
    Lost,
    /// A newer connection with the same peer took its place.
    Replaced,
    /// The peer broke a rule of the protocol.
    Broken,
    /// The peer took no data for too long.
    Stalled,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ClosedHere => "closed",
            Self::ClosedThere => "the other side closed the connection",
            Self::Lost => "the connection was lost",
            Self::Replaced => "a newer connection took its place",
            Self::Broken => "the other side broke the protocol",
            Self::Stalled => "the other side takes no data",
        })
    }
}

impl std::error::Error for Reason {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The message is larger than 1 MiB. The connection stays open.
    TooLarge,
    Closed(Reason),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("the message is larger than 1 MiB"),
            Self::Closed(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for SendError {}

/// One QUIC connection, with the reason if this side ended it.
#[derive(Clone)]
pub(crate) struct Link {
    pub conn: endpoint::Connection,
    ended: Arc<OnceLock<Reason>>,
}

impl Link {
    pub fn new(conn: endpoint::Connection) -> Self {
        Self { conn, ended: Arc::default() }
    }

    pub fn close(&self, reason: Reason) {
        // After the peer closed, its reason is the true one.
        if self.conn.close_reason().is_none() && self.ended.set(reason).is_ok() {
            self.conn.close(code(reason).into(), b"");
        }
    }

    /// Only for a connection that ended.
    pub fn reason(&self) -> Reason {
        if let Some(reason) = self.ended.get() {
            return *reason;
        }
        match self.conn.close_reason() {
            Some(ConnectionError::ApplicationClosed(close))
                if close.error_code == code(Reason::Replaced).into() =>
            {
                Reason::Replaced
            }
            Some(ConnectionError::ApplicationClosed(_) | ConnectionError::ConnectionClosed(_)) => {
                Reason::ClosedThere
            }
            Some(ConnectionError::LocallyClosed) | None => Reason::ClosedHere,
            Some(_) => Reason::Lost,
        }
    }

    fn close_for(&self, error: WireError) -> Reason {
        self.close(match error {
            WireError::Ended => Reason::ClosedThere,
            WireError::Broken => Reason::Broken,
            WireError::Stalled => Reason::Stalled,
        });
        self.reason()
    }
}

fn code(reason: Reason) -> u32 {
    match reason {
        Reason::ClosedHere | Reason::ClosedThere => 0,
        Reason::Replaced => 1,
        Reason::Broken => 2,
        Reason::Stalled => 3,
        Reason::Lost => 4,
    }
}

/// Bytes that wait in memory for one connection before QUIC takes them. One full frame fits.
const QUEUE: usize = MAX_FRAME;

/// An encoded message.
pub(crate) struct Frame {
    pub bytes: Vec<u8>,
    /// Better lost than sent through a relay.
    pub only_direct: bool,
}

type Queued = (Frame, OwnedSemaphorePermit);

/// Sends messages, in order. All clones share one queue.
#[derive(Clone)]
pub struct Sender {
    link: Link,
    space: Arc<Semaphore>,
    queue: mpsc::UnboundedSender<Queued>,
    direct: Arc<Shared>,
}

/// How packets travel to a peer now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    /// Through a relay, which sees no content.
    Relay,
}

fn route(link: &Link, direct: &Shared) -> Option<Route> {
    if direct.is_direct() {
        return Some(Route::Direct);
    }
    let paths = link.conn.paths();
    let path = paths.iter().find(|path| path.is_selected())?;
    Some(if path.is_relay() { Route::Relay } else { Route::Direct })
}

/// The first byte of a datagram with voice. `Inner::probe` sends others.
const VOICE: u8 = 1;

impl Sender {
    /// May get lost, and never waits behind messages.
    pub fn send_voice(&self, frame: &[u8]) {
        let bytes: Vec<u8> = std::iter::once(VOICE).chain(frame.iter().copied()).collect();
        let _ = self.link.conn.send_datagram(bytes.into());
    }

    /// The next voice frame of the peer. `None` after the connection ended.
    pub async fn hear(&self) -> Option<Vec<u8>> {
        loop {
            let datagram = self.link.conn.read_datagram().await.ok()?;
            if let Some((&VOICE, frame)) = datagram.split_first() {
                return Some(frame.to_vec());
            }
        }
    }

    /// `None` while no path is chosen.
    pub fn route(&self) -> Option<Route> {
        route(&self.link, &self.direct)
    }

    #[cfg(test)]
    pub(crate) fn direct_state(&self) -> Arc<Shared> {
        self.direct.clone()
    }

    /// Starts the task that writes. `first` goes before all messages.
    pub(crate) fn start(
        link: Link,
        stream: SendStream,
        first: Option<Vec<u8>>,
        stall: Duration,
        (direct, mut orders): (Arc<Shared>, Orders),
    ) -> Self {
        let (queue, mut queued) = mpsc::unbounded_channel::<Queued>();
        let mut out = Outbound::new(stream, direct.clone(), stall);
        let sender = Self { link, space: Arc::new(Semaphore::new(QUEUE)), queue, direct };
        // Only the caller's senders keep the queue open.
        let writer = sender.link.clone();
        let shared = sender.direct.clone();
        task::spawn(async move {
            let write = async {
                if let Some(frame) = first {
                    out.write(&frame).await?;
                }
                loop {
                    tokio::select! {
                        biased;
                        () = out.died() => out.back().await?,
                        Some(order) = orders.recv() => out.obey(order).await?,
                        // The permit makes space again when the frame is written.
                        next = queued.recv() => match next {
                            Some((frame, _permit)) => {
                                if !frame.only_direct || route(&writer, &shared) == Some(Route::Direct) {
                                    out.write(&frame.bytes).await?;
                                }
                            }
                            None => return Ok(()),
                        },
                    }
                }
            };
            tokio::select! {
                result = write => if let Err(error) = result {
                    writer.close_for(error);
                },
                _ = writer.conn.closed() => {}
            }
        });
        sender
    }

    /// Waits while the queue is full: that is how a slow peer slows the caller. `Ok` means
    /// queued, not delivered. Dropping the future sends the whole message or nothing.
    pub async fn send(&self, message: &Message) -> Result<(), SendError> {
        let bytes = message.encode().ok_or(SendError::TooLarge)?;
        self.send_frame(Frame { bytes, only_direct: false }).await
    }

    pub(crate) async fn send_frame(&self, frame: Frame) -> Result<(), SendError> {
        let size = u32::try_from(frame.bytes.len()).map_err(|_| SendError::TooLarge)?;
        let closed = || SendError::Closed(self.link.reason());
        let permit = tokio::select! {
            biased;
            _ = self.link.conn.closed() => return Err(closed()),
            permit = self.space.clone().acquire_many_owned(size) => permit,
        };
        let permit = permit.map_err(|_| closed())?;
        self.queue.send((frame, permit)).map_err(|_| closed())
    }
}

impl fmt::Debug for Sender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sender")
    }
}

/// A connection to a device that proved itself. Dropping it closes the connection, and what is
/// still queued may be lost: only an answer of the peer shows that something arrived.
pub struct Connection {
    id: ConnectionId,
    peer: Peer,
    sender: Sender,
    /// In a box, because `Event` carries connections by value.
    reader: Box<Reader>,
    /// While the peer sends over a direct channel.
    inbound: Option<Inbound>,
}

impl Connection {
    pub(crate) fn new(id: ConnectionId, peer: Peer, sender: Sender, reader: Reader) -> Self {
        Self { id, peer, sender, reader: Box::new(reader), inbound: None }
    }

    pub fn id(&self) -> ConnectionId {
        self.id
    }

    pub fn peer(&self) -> Peer {
        self.peer
    }

    /// Can be used while `receive` waits, and from other tasks.
    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub async fn send(&self, message: &Message) -> Result<(), SendError> {
        self.sender.send(message).await
    }

    /// The next message. Dropping the future loses nothing. While nobody calls this, the peer
    /// can send only until the QUIC window is full.
    pub async fn receive(&mut self) -> Result<Message, Reason> {
        loop {
            let error = match self.frame().await {
                Ok(frame) => match Message::decode(&frame) {
                    Ok(Some(message)) => return Ok(message),
                    // From a newer version.
                    Ok(None) => continue,
                    Err(_) => WireError::Broken,
                },
                Err(error) => error,
            };
            return Err(self.sender.link.close_for(error));
        }
    }

    /// The next message as bytes, from the way that the peer uses now.
    async fn frame(&mut self) -> Result<Vec<u8>, WireError> {
        loop {
            if let Some(inbound) = &mut self.inbound {
                if let Some(frame) = inbound.frame()? {
                    return Ok(frame);
                }
                if inbound.is_over() {
                    self.inbound = None;
                }
            }
            let frame = match &mut self.inbound {
                Some(inbound) => tokio::select! {
                    biased;
                    frame = self.reader.frame(MAX_FRAME) => frame?,
                    piece = inbound.read() => {
                        inbound.push(&piece);
                        continue;
                    }
                },
                None => self.reader.frame(MAX_FRAME).await?,
            };
            let direct = &self.sender.direct;
            match (Signal::decode(&frame)?, &mut self.inbound) {
                (None, None) => return Ok(frame),
                (Some(Signal::Start(attempt)), None) => {
                    self.inbound = Some(Inbound::new(attempt, direct));
                }
                (Some(signal @ (Signal::Rest(..) | Signal::Back)), Some(inbound)) => {
                    inbound.rest(signal)?;
                }
                // On the wrong way, so the order would be lost.
                (None | Some(Signal::Start(_)), Some(_))
                | (Some(Signal::Rest(..) | Signal::Back), None) => return Err(WireError::Broken),
                (Some(signal), _) => direct.tell(News::Signal(signal)),
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.sender.link.close(Reason::ClosedHere);
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection").field("id", &self.id).field("peer", &self.peer).finish()
    }
}

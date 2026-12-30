use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use loft_data::DeviceId;
use n0_future::task::{self, AbortOnDropHandle};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use crate::{
    Address, Config, Connection, ConnectionId, Event, Events, Message, Net, Peer, Route, Sender,
    StartError, connection::Frame,
};

/// All connections of a `Net` as one stream of events, for a caller that handles one event at a
/// time. A device appears connected at most once, and nothing arrives from it after
/// `Disconnected`.
pub struct Hub {
    net: Net,
    events: Events,
    inbox: mpsc::Receiver<(DeviceId, ConnectionId, Message)>,
    /// For the task of each new connection.
    inbox_sender: mpsc::Sender<(DeviceId, ConnectionId, Message)>,
    voice: mpsc::Receiver<(DeviceId, ConnectionId, Vec<u8>)>,
    voice_sender: mpsc::Sender<(DeviceId, ConnectionId, Vec<u8>)>,
    links: HashMap<DeviceId, Link>,
    /// Found together with another event.
    next: Option<Incoming>,
}

struct Link {
    id: ConnectionId,
    outbox: mpsc::UnboundedSender<(Frame, OwnedSemaphorePermit)>,
    space: Arc<Semaphore>,
    task: AbortOnDropHandle<()>,
    sender: Sender,
}

/// Encoded bytes that may wait for one device. A peer that reads slowly but never stops is not
/// caught by the `stall` limit, and could otherwise use up the memory.
const OUTBOX: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub enum Incoming {
    Connected(Peer),
    Disconnected(DeviceId),
    Message(DeviceId, Message),
    Voice(DeviceId, Vec<u8>),
}

impl Hub {
    pub async fn start(config: Config) -> Result<Self, StartError> {
        let (net, events) = Net::start(config).await?;
        // Small, so that a busy caller slows the peers instead of using memory.
        let (inbox_sender, inbox) = mpsc::channel(16);
        let (voice_sender, voice) = mpsc::channel(50);
        let links = HashMap::new();
        Ok(Self { net, events, inbox, inbox_sender, voice, voice_sender, links, next: None })
    }

    pub fn net(&self) -> &Net {
        &self.net
    }

    pub fn keep_connected(&self, addresses: impl IntoIterator<Item = Address>) {
        self.net.keep_connected(addresses);
    }

    /// The devices that may learn the addresses of this one. See `Net::allow_direct`.
    pub fn allow_direct(&self, devices: BTreeSet<DeviceId>) {
        self.net.allow_direct(devices);
    }

    /// `None` after the network ended. Dropping the future loses nothing.
    pub async fn next(&mut self) -> Option<Incoming> {
        loop {
            if let Some(next) = self.next.take() {
                return Some(next);
            }
            tokio::select! {
                event = self.events.next() => match event? {
                    Event::Connected(connection) => {
                        let peer = connection.peer();
                        let link = self.link(connection);
                        if self.links.insert(peer.device, link).is_some() {
                            self.next = Some(Incoming::Connected(peer));
                            return Some(Incoming::Disconnected(peer.device));
                        }
                        return Some(Incoming::Connected(peer));
                    }
                    Event::Disconnected { peer, id, .. } => {
                        if self.links.get(&peer.device).is_some_and(|link| link.id == id) {
                            self.links.remove(&peer.device);
                            return Some(Incoming::Disconnected(peer.device));
                        }
                    }
                },
                Some((device, id, frame)) = self.voice.recv() => {
                    if self.links.get(&device).is_some_and(|link| link.id == id) {
                        return Some(Incoming::Voice(device, frame));
                    }
                }
                Some((device, id, message)) = self.inbox.recv() => {
                    if self.links.get(&device).is_some_and(|link| link.id == id) {
                        return Some(Incoming::Message(device, message));
                    }
                }
            }
        }
    }

    fn link(&self, mut connection: Connection) -> Link {
        let (id, device, sender) = (connection.id(), connection.peer().device, connection.sender());
        let (outbox, mut queued) = mpsc::unbounded_channel();
        let inbox = self.inbox_sender.clone();
        let voice = self.voice_sender.clone();
        let writer = sender.clone();
        let task = task::spawn(async move {
            let read = async {
                while let Ok(message) = connection.receive().await {
                    if inbox.send((device, id, message)).await.is_err() {
                        break;
                    }
                }
            };
            let hear = async {
                while let Some(frame) = writer.hear().await {
                    // Late voice is worth nothing, so it does not wait.
                    let _ = voice.try_send((device, id, frame));
                }
            };
            let write = async {
                while let Some((frame, _permit)) = queued.recv().await {
                    if writer.send_frame(frame).await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(read, write, hear);
        });
        let space = Arc::new(Semaphore::new(OUTBOX));
        Link { id, outbox, space, task: AbortOnDropHandle::new(task), sender }
    }

    /// Does nothing if the device is not connected, or if the message is larger than 1 MiB.
    /// Disconnects a device for which too much waits: after it returns, its `Have` says what is
    /// still missing.
    pub fn send(&self, to: DeviceId, message: Message) {
        self.put(to, &message, false);
    }

    /// Like `send`, but the message gets lost if there is no direct path when its turn comes. For
    /// bulk data that must not load a relay. If the path dies, up to half a megabyte and one
    /// message still go through the relay. Only an answer of the peer shows what arrived.
    pub fn send_direct(&self, to: DeviceId, message: Message) {
        self.put(to, &message, true);
    }

    fn put(&self, to: DeviceId, message: &Message, only_direct: bool) {
        let (Some(link), Some(bytes)) = (self.links.get(&to), message.encode()) else { return };
        let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        match link.space.clone().try_acquire_many_owned(size) {
            Ok(permit) => {
                let _ = link.outbox.send((Frame { bytes, only_direct }, permit));
            }
            // The task owns the connection, and `Net` reports its end.
            Err(_) => link.task.abort(),
        }
    }

    /// Does nothing if the device is not connected.
    pub fn send_voice(&self, to: DeviceId, frame: &[u8]) {
        if let Some(link) = self.links.get(&to) {
            link.sender.send_voice(frame);
        }
    }

    /// How each connected device is reached now.
    pub fn routes(&self) -> HashMap<DeviceId, Route> {
        self.links.iter().filter_map(|(d, link)| Some((*d, link.sender.route()?))).collect()
    }

    /// Closes the connection of a device. Its `Disconnected` still arrives.
    pub fn disconnect(&self, device: DeviceId) {
        if let Some(link) = self.links.get(&device) {
            link.task.abort();
        }
    }

    /// Ends all connections and tells the peers.
    pub async fn close(self) {
        self.net.close().await;
    }
}

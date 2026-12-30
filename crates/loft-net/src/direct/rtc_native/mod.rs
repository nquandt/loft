//! One WebRTC data channel of a native program, to a browser.

mod candidate;
mod sockets;
mod stun;
#[cfg(test)]
mod tests;

use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

use n0_future::task::{self, AbortOnDropHandle};
use str0m::{
    Event, IceConnectionState, Input, Output, RtcError,
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    channel::{ChannelConfig, ChannelId},
    net::{Protocol, Receive},
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

use self::{
    candidate::Remote,
    sockets::{Datagram, Sockets},
};
use super::{Lane, News, Shared};

/// It tells a device its own public address, and sees nothing else. The web app uses the same one.
const STUN: &str = "stun.cloudflare.com:3478";
/// How long only the addresses of the own network are tried. See `rtc_web.rs`.
const LOCAL_FIRST: Duration = Duration::from_millis(800);
/// The real ones have about 1 KB. They come from the peer.
const MAX_SDP: usize = 16 * 1024;
/// Of the peer, in one attempt. Each one costs packets to an address that the peer names.
const MAX_CANDIDATES: usize = 32;
/// More than the window of the lane, so only the tests fill it.
const BUFFER: usize = if cfg!(test) { 40 * 1024 } else { 1024 * 1024 };
/// Packets that wait behind a full buffer. The window of the lane allows 131 072 of the smallest
/// ones; a peer that asks for answers and takes none would add more without end.
const MAX_WAITING: usize = 200_000;

enum Order {
    Offer(oneshot::Sender<String>),
    Answer(String, oneshot::Sender<String>),
    Accept(String, oneshot::Sender<()>),
    Candidate(String),
}

/// Dropping it closes the channel.
pub struct Rtc {
    orders: mpsc::UnboundedSender<Order>,
    _session: AbortOnDropHandle<()>,
}

impl Rtc {
    pub const WORKS: bool = true;
    pub const NATIVE: bool = true;

    pub fn new(
        lane: Arc<Lane>,
        packets: mpsc::UnboundedReceiver<Vec<u8>>,
        shared: Arc<Shared>,
    ) -> Option<Self> {
        Some(Self::with_stun(lane, packets, shared, STUN))
    }

    fn with_stun(
        lane: Arc<Lane>,
        packets: mpsc::UnboundedReceiver<Vec<u8>>,
        shared: Arc<Shared>,
        stun: &'static str,
    ) -> Self {
        let (orders, take_orders) = mpsc::unbounded_channel();
        let end = End { number: lane.attempt, shared };
        let session = task::spawn(async move {
            // However the session ends, also by a panic, the other tasks hear of it.
            let end = end;
            let _ = run(lane, packets, &end, take_orders, stun).await;
        });
        Self { orders, _session: AbortOnDropHandle::new(session) }
    }

    pub async fn offer(&self) -> Option<String> {
        self.ask(Order::Offer).await
    }

    pub async fn answer(&self, offer: &str) -> Option<String> {
        self.ask(|answer| Order::Answer(offer.into(), answer)).await
    }

    pub async fn accept(&self, answer: &str) -> Option<()> {
        self.ask(|done| Order::Accept(answer.into(), done)).await
    }

    pub async fn candidate(&self, json: &str) {
        let _ = self.orders.send(Order::Candidate(json.into()));
    }

    /// `None` if the session ended, because the order made no sense or for another reason.
    async fn ask<T>(&self, order: impl FnOnce(oneshot::Sender<T>) -> Order) -> Option<T> {
        let (answer, answered) = oneshot::channel();
        self.orders.send(order(answer)).ok()?;
        answered.await.ok()
    }
}

struct End {
    number: u32,
    shared: Arc<Shared>,
}

impl Drop for End {
    fn drop(&mut self) {
        self.shared.tell(News::Closed(self.number));
    }
}

/// The session is over. The reason helps nobody: the messages go on over the relay.
struct Over;

impl From<RtcError> for Over {
    fn from(_: RtcError) -> Self {
        Self
    }
}

impl From<io::Error> for Over {
    fn from(_: io::Error) -> Self {
        Self
    }
}

/// What a side task found.
enum Found {
    StunServers(Vec<std::net::SocketAddr>),
    /// A public address of this side, for the peer.
    Public(str0m::Candidate),
    Remote(Vec<str0m::Candidate>),
}

struct Session<'a> {
    rtc: str0m::Rtc,
    lane: Arc<Lane>,
    end: &'a End,
    sockets: Sockets,
    started: Instant,
    channel: Option<ChannelId>,
    pending: Option<SdpPendingOffer>,
    side_tasks: JoinSet<Found>,
    candidates: usize,
    connected: bool,
    open: bool,
    /// The buffer of the channel had no space for it.
    waiting: Option<Vec<u8>>,
}

async fn run(
    lane: Arc<Lane>,
    mut packets: mpsc::UnboundedReceiver<Vec<u8>>,
    end: &End,
    mut orders: mpsc::UnboundedReceiver<Order>,
    stun: &'static str,
) -> Result<(), Over> {
    let started = Instant::now();
    let sockets = Sockets::open().await?;
    let mut rtc = str0m::Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .set_sctp_max_buffered_amount(BUFFER)
        .build(started);
    for address in sockets.addresses() {
        if let Ok(candidate) = str0m::Candidate::host(address, "udp") {
            rtc.add_local_candidate(candidate);
        }
    }
    let mut side_tasks = JoinSet::new();
    side_tasks.spawn(async move { Found::StunServers(sockets::lookup(stun).await) });
    let mut session = Session {
        rtc,
        lane,
        end,
        sockets,
        started,
        channel: None,
        pending: None,
        side_tasks,
        candidates: 0,
        connected: false,
        open: false,
        waiting: None,
    };
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let due = session.drain().await?;
        if let Some(packet) = session.waiting.take() {
            session.send(packet)?;
            if session.waiting.is_none() {
                continue;
            }
        }
        if !session.rtc.is_alive() || packets.len() > MAX_WAITING {
            return Err(Over);
        }
        let due = session.sockets.ask_stun(Instant::now()).await.map_or(due, |at| due.min(at));
        tokio::select! {
            order = orders.recv() => session.obey(order.ok_or(Over)?)?,
            Some(packet) = packets.recv(), if session.open && session.waiting.is_none() => {
                session.send(packet)?;
            }
            // One at a time: str0m gives up for good if about 30 records wait inside it.
            datagram = session.sockets.receive(&mut buffer) => session.receive(datagram?)?,
            Some(Ok(found)) = session.side_tasks.join_next() => session.found(found),
            () = tokio::time::sleep_until(due.into()) => {}
        }
        session.rtc.handle_input(Input::Timeout(Instant::now()))?;
    }
}

impl Session<'_> {
    fn obey(&mut self, order: Order) -> Result<(), Over> {
        // Both sides know the channel, as in the web app.
        let config = ChannelConfig { label: "loft".into(), negotiated: Some(0), ..<_>::default() };
        match order {
            Order::Offer(answer) => {
                let mut api = self.rtc.sdp_api();
                self.channel = Some(api.add_channel_with_config(config));
                let (offer, pending) = api.apply().ok_or(Over)?;
                self.pending = Some(pending);
                let _ = answer.send(offer.to_sdp_string());
            }
            Order::Answer(offer, answer) => {
                let offer = self.without_candidates(&offer)?;
                let offer = SdpOffer::from_sdp_string(&offer).map_err(|_| Over)?;
                self.channel = Some(self.rtc.direct_api().create_data_channel(config));
                let _ = answer.send(self.rtc.sdp_api().accept_offer(offer)?.to_sdp_string());
            }
            Order::Accept(answer, done) => {
                let answer = self.without_candidates(&answer)?;
                let answer = SdpAnswer::from_sdp_string(&answer).map_err(|_| Over)?;
                let pending = self.pending.take().ok_or(Over)?;
                self.rtc.sdp_api().accept_answer(pending, answer)?;
                let _ = done.send(());
            }
            Order::Candidate(json) => {
                if let Some(text) = candidate::from_json(&json) {
                    self.candidate(&text);
                }
            }
        }
        Ok(())
    }

    /// Takes the candidates out of a description, and treats them like those that come later.
    /// str0m refuses all of it if one has a name in place of an address.
    fn without_candidates(&mut self, sdp: &str) -> Result<String, Over> {
        if sdp.len() > MAX_SDP {
            return Err(Over);
        }
        let mut rest = String::new();
        for line in sdp.lines() {
            match line.strip_prefix("a=").filter(|line| line.starts_with("candidate:")) {
                Some(text) => self.candidate(text),
                None => rest.extend([line, "\r\n"]),
            }
        }
        Ok(rest)
    }

    fn candidate(&mut self, text: &str) {
        self.candidates += 1;
        if self.candidates > MAX_CANDIDATES {
            return;
        }
        match candidate::read(text) {
            Some(Remote::Address(candidate)) => self.found(Found::Remote(vec![candidate])),
            Some(Remote::Name(name)) => {
                self.side_tasks.spawn(async { Found::Remote(name.resolve().await) });
            }
            None => {}
        }
    }

    fn found(&mut self, found: Found) {
        match found {
            Found::StunServers(servers) => self.sockets.use_stun(&servers),
            // A check to the public address of a browser on the same network breaks the socket
            // of WebKit. So no more of them once a path works.
            Found::Public(_) | Found::Remote(_) if self.connected => {}
            Found::Public(candidate) => {
                if let Some(candidate) = self.rtc.add_local_candidate(candidate) {
                    let json = candidate::to_json(candidate);
                    self.end.shared.tell(News::Candidate(self.end.number, json));
                }
            }
            Found::Remote(candidates) => {
                for candidate in candidates {
                    self.rtc.add_remote_candidate(candidate);
                }
            }
        }
    }

    fn receive(&mut self, datagram: Datagram<'_>) -> Result<(), Over> {
        let Datagram { from, to, bytes } = datagram;
        if let Some(public) = self.sockets.stun_answer(from, to, bytes) {
            if let Ok(candidate) = str0m::Candidate::server_reflexive(public, to, "udp") {
                let at = self.started + LOCAL_FIRST;
                self.side_tasks.spawn(async move {
                    tokio::time::sleep_until(at.into()).await;
                    Found::Public(candidate)
                });
            }
            return Ok(());
        }
        // Anyone can send anything to the port.
        let Ok(contents) = bytes.try_into() else { return Ok(()) };
        let receive = Receive { proto: Protocol::Udp, source: from, destination: to, contents };
        let input = Input::Receive(Instant::now(), receive);
        if self.rtc.accepts(&input) {
            self.rtc.handle_input(input)?;
        }
        Ok(())
    }

    fn send(&mut self, packet: Vec<u8>) -> Result<(), Over> {
        let mut channel = self.channel.and_then(|id| self.rtc.channel(id)).ok_or(Over)?;
        if !channel.write(true, &packet)? {
            self.waiting = Some(packet);
        }
        Ok(())
    }

    /// Lets str0m say everything that it has to say. Returns when it wants to be called again.
    async fn drain(&mut self) -> Result<Instant, Over> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(out) => {
                    self.sockets.send(out.source, out.destination, &out.contents).await;
                }
                Output::Event(event) => self.event(event)?,
            }
        }
    }

    fn event(&mut self, event: Event) -> Result<(), Over> {
        match event {
            Event::IceConnectionStateChange(state) => {
                self.connected |= state.is_connected();
                // Before a path works it only means that more candidates are needed.
                if self.connected && state == IceConnectionState::Disconnected {
                    return Err(Over);
                }
            }
            Event::ChannelOpen(id, _) => {
                // There is only one. More of them would use up memory.
                if self.channel != Some(id) {
                    return Err(Over);
                }
                self.open = true;
                self.end.shared.tell(News::Open(self.end.number));
            }
            Event::ChannelData(data) if data.binary => self.lane.arrived(&data.data),
            Event::ChannelClose(_) => return Err(Over),
            _ => {}
        }
        Ok(())
    }
}

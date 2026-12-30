//! Native WebRTC driver: answers one SDP offer and pumps packets for one [`Link`].

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use bytes::Bytes;
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
    change::SdpOffer,
    channel::ChannelId,
    net::{Protocol, Receive},
};
use tokio::{net::UdpSocket, sync::mpsc};
use webrtc_transport::{Hub, Link};

use crate::stun;

/// How long local addresses get before the page's public address is tried too.
///
/// On one network, a check to the page's public address comes back from the router and
/// breaks the UDP socket of WebKit (seen in Playwright's WebKit 27.2, every time).
const LOCAL_FIRST: Duration = Duration::from_millis(500);
const SETUP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Default)]
pub struct Control {
    /// Drops all WebRTC UDP, as a strict firewall does.
    pub blocked: AtomicBool,
    /// The ICE pair in use, for display.
    pub pair: Mutex<Option<String>>,
}

struct Packet {
    from: SocketAddr,
    to: SocketAddr,
    data: Vec<u8>,
}

/// Answers `offer` and starts the session task. The peer must be authenticated.
pub async fn answer(
    offer: &str,
    hub: &Hub,
    peer: iroh::EndpointId,
    stun_server: Option<SocketAddr>,
    control: Arc<Control>,
) -> Result<String> {
    let mut public = Vec::new();
    let mut kept = String::new();
    for line in offer.split_inclusive('\n') {
        if let Some(candidate) = line.trim_end().strip_prefix("a=") {
            // str0m rejects mDNS names. The browser's checks reveal its address instead.
            if candidate.starts_with("candidate:") && candidate.contains(".local ") {
                continue;
            }
            if candidate.starts_with("candidate:") && candidate.contains(" typ srflx ") {
                public.extend(Candidate::from_sdp_string(candidate));
                continue;
            }
        }
        kept.push_str(line);
    }
    let offer = SdpOffer::from_sdp_string(&kept).context("offer")?;

    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .set_stats_interval(Some(Duration::from_secs(1)))
        .set_sctp_max_buffered_amount(1024 * 1024)
        .build(Instant::now());
    let (tx, packets) = mpsc::channel(4096);
    let mut sockets = Vec::new();
    for iface in if_addrs::get_if_addrs()? {
        if iface.is_loopback() || iface.is_link_local() {
            continue;
        }
        let Ok(socket) = UdpSocket::bind((iface.ip(), 0)).await else {
            continue;
        };
        let local = socket.local_addr()?;
        rtc.add_local_candidate(Candidate::host(local, "udp")?);
        if let (Some(server), true) = (stun_server, local.is_ipv4()) {
            match stun::public_addr(&socket, server).await {
                Ok(seen) if seen != local => {
                    // The address itself is private, so it is not printed.
                    println!(
                        "webrtc: STUN found a public address, port kept: {}",
                        seen.port() == local.port()
                    );
                    rtc.add_local_candidate(Candidate::server_reflexive(seen, local, "udp")?);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("{local}: {err:#}"),
            }
        }
        let socket = Arc::new(socket);
        tokio::spawn(read_socket(socket.clone(), local, tx.clone()));
        sockets.push((local, socket));
    }
    drop(tx);

    let hub = hub.clone();
    let answer = rtc.sdp_api().accept_offer(offer)?.to_sdp_string();
    let session = Session {
        rtc,
        sockets,
        packets,
        attach: Box::new(move || hub.attach(peer)),
        link: None,
        channel: None,
        public,
        control,
    };
    tokio::spawn(async move {
        let control = session.control.clone();
        if let Err(err) = session.run().await {
            tracing::warn!("WebRTC session failed: {err:#}");
        }
        *control.pair.lock().expect("poisoned") = None;
        println!("webrtc: session ended");
    });
    Ok(answer)
}

/// Ends when the session drops the receiver and one more packet arrives, or on abort
/// of the runtime. The session closes the queue, and `closed()` ends the wait.
async fn read_socket(socket: Arc<UdpSocket>, to: SocketAddr, tx: mpsc::Sender<Packet>) {
    let mut buf = vec![0; 65536];
    loop {
        let received = tokio::select! {
            received = socket.recv_from(&mut buf) => received,
            () = tx.closed() => return,
        };
        let Ok((len, from)) = received else { continue };
        let data = buf[..len].to_vec();
        if tx.send(Packet { from, to, data }).await.is_err() {
            return;
        }
    }
}

struct Session {
    rtc: Rtc,
    sockets: Vec<(SocketAddr, Arc<UdpSocket>)>,
    packets: mpsc::Receiver<Packet>,
    /// Called when the channel opens, so an older channel works until then.
    attach: Box<dyn Fn() -> Link + Send>,
    link: Option<Link>,
    channel: Option<ChannelId>,
    /// The page's public addresses, until they are needed. See [`LOCAL_FIRST`].
    public: Vec<Candidate>,
    control: Arc<Control>,
}

impl Session {
    async fn run(mut self) -> Result<()> {
        let started = Instant::now();
        let mut waiting: Option<Bytes> = None;
        while self.rtc.is_alive() {
            let mut wake_at = self.drain().await?;
            if !self.public.is_empty() {
                let due = started + LOCAL_FIRST;
                if Instant::now() >= due {
                    println!("webrtc: trying the page's public address");
                    for candidate in self.public.drain(..) {
                        self.rtc.add_remote_candidate(candidate);
                    }
                    self.rtc.handle_input(Input::Timeout(Instant::now()))?;
                    continue;
                }
                wake_at = wake_at.min(due);
            }
            if self.channel.is_none() && started.elapsed() > SETUP_TIMEOUT {
                anyhow::bail!("no data channel after {SETUP_TIMEOUT:?}");
            }

            let channel = self.channel.and_then(|id| self.rtc.channel(id));
            if let (Some(mut channel), Some(link)) = (channel, &self.link) {
                let mut wrote = false;
                while let Some(packet) = waiting.take().or_else(|| link.try_next()) {
                    if !channel.write(true, &packet)? {
                        waiting = Some(packet);
                        break;
                    }
                    wrote = true;
                }
                if wrote {
                    continue;
                }
            }

            let outbound = async {
                match &self.link {
                    Some(link) if waiting.is_none() => link.next().await,
                    _ => std::future::pending().await,
                }
            };
            tokio::select! {
                packet = self.packets.recv() => {
                    let Some(packet) = packet else { break };
                    self.receive(packet)?;
                    // Drain after every packet: str0m fails for good if about 30 DTLS
                    // records wait inside it.
                    for _ in 0..32 {
                        self.drain().await?;
                        let Ok(packet) = self.packets.try_recv() else { break };
                        self.receive(packet)?;
                    }
                }
                packet = outbound => waiting = Some(packet),
                () = tokio::time::sleep_until(wake_at.into()) => {}
            }
            self.rtc.handle_input(Input::Timeout(Instant::now()))?;
        }
        Ok(())
    }

    fn receive(&mut self, packet: Packet) -> Result<()> {
        if self.control.blocked.load(Relaxed) {
            return Ok(());
        }
        // Anyone can send junk to the port, so a parse error is not fatal.
        let Ok(contents) = packet.data.as_slice().try_into() else {
            return Ok(());
        };
        let input = Input::Receive(
            Instant::now(),
            Receive { proto: Protocol::Udp, source: packet.from, destination: packet.to, contents },
        );
        if self.rtc.accepts(&input) {
            self.rtc.handle_input(input)?;
        }
        Ok(())
    }

    /// Runs str0m until it has nothing more to say. Returns when to call it again.
    async fn drain(&mut self) -> Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(out) => {
                    if self.control.blocked.load(Relaxed) {
                        continue;
                    }
                    let socket = self.sockets.iter().find(|(addr, _)| *addr == out.source);
                    if let Some((_, socket)) = socket {
                        let _ = socket.send_to(&out.contents, out.destination).await;
                    }
                }
                Output::Event(event) => self.event(event),
            }
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::IceConnectionStateChange(state) => {
                println!("webrtc: ICE {state:?}");
                if state.is_connected() {
                    self.public.clear();
                }
                if state == IceConnectionState::Disconnected {
                    self.link = None;
                    // The page starts a new session. That is simpler than an ICE restart.
                    self.rtc.disconnect();
                }
            }
            Event::ChannelOpen(id, label) => {
                println!("webrtc: channel {label:?} open");
                self.channel = Some(id);
                self.link = Some((self.attach)());
            }
            Event::ChannelData(data) => {
                if let Some(link) = &self.link {
                    link.deliver(data.data.into());
                }
            }
            Event::ChannelClose(_) => self.rtc.disconnect(),
            Event::PeerStats(stats) => {
                if let Some(pair) = stats.selected_candidate_pair {
                    *self.control.pair.lock().expect("poisoned") = Some(format!(
                        "{:?} {} <-> {}",
                        pair.protocol, pair.local.addr, pair.remote.addr
                    ));
                }
            }
            _ => {}
        }
    }
}

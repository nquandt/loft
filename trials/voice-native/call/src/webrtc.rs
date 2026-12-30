//! Desktop to browser: WebRTC with `str0m`.
//!
//! The offer and the answer hold the fingerprints of the keys, so they must go over a channel
//! that proves who is on the other side.

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    format::Codec,
    media::{Direction, MediaKind, Mid},
    net::{Protocol, Receive},
    rtp::RtpWrite,
};
use tokio::{net::UdpSocket, sync::mpsc, time::sleep_until};
use voice_engine::{Audio, Outgoing, Packet};

use crate::{
    Call, Line, State,
    impair::{Delay, Impairment},
};

const SETUP_TIMEOUT: Duration = Duration::from_secs(20);
/// Public addresses wait this long. On one network, a check to the browser's own public address
/// breaks the socket of WebKit (measured in `trials/webrtc`).
const LOCAL_FIRST: Duration = Duration::from_millis(500);

/// An offer that waits for its answer.
pub struct Offered {
    rtc: Rtc,
    pending: SdpPendingOffer,
    mid: Mid,
    wire: Wire,
}

/// Makes an offer for the browser to answer. No microphone is open yet.
pub async fn offer(impairment: Impairment) -> Result<(Offered, String)> {
    let (mut rtc, wire) = new(impairment).await?;
    let mut api = rtc.sdp_api();
    let mid = api.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
    let (offer, pending) = api.apply().context("empty offer")?;
    Ok((Offered { rtc, pending, mid, wire }, offer.to_sdp_string()))
}

impl Offered {
    pub fn answered(mut self, answer: &str, sound: (Audio, Outgoing)) -> Result<Call> {
        let (answer, later) = split(answer);
        let answer = SdpAnswer::from_sdp_string(&answer).context("answer")?;
        self.rtc.sdp_api().accept_answer(self.pending, answer)?;
        Ok(start(self.rtc, self.wire, later, Some(self.mid), sound))
    }
}

/// Answers the offer of a browser.
pub async fn answer(
    offer: &str,
    sound: (Audio, Outgoing),
    impairment: Impairment,
) -> Result<(Call, String)> {
    let (mut rtc, wire) = new(impairment).await?;
    let (offer, later) = split(offer);
    let offer = SdpOffer::from_sdp_string(&offer).context("offer")?;
    let answer = rtc.sdp_api().accept_offer(offer)?.to_sdp_string();
    Ok((start(rtc, wire, later, None, sound), answer))
}

async fn new(impairment: Impairment) -> Result<(Rtc, Wire)> {
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .enable_opus(true, false)
        // Whole RTP packets, in the order of arrival. The jitter buffer of the engine sorts them.
        .set_rtp_mode(true)
        .set_stats_interval(Some(Duration::from_secs(1)))
        .build(Instant::now());
    let wire = Wire::open(impairment).await?;
    for (local, _) in &wire.sockets {
        rtc.add_local_candidate(Candidate::host(*local, "udp")?);
    }
    Ok((rtc, wire))
}

/// Takes out what `str0m` cannot use yet: names that only the browser's network resolves, and
/// public addresses, which come back for later.
fn split(sdp: &str) -> (String, Vec<Candidate>) {
    let mut later = Vec::new();
    let kept = sdp.split_inclusive('\n').filter(|line| {
        let Some(candidate) = line.trim_end().strip_prefix("a=candidate:") else { return true };
        if candidate.contains(" typ srflx ") {
            later.extend(Candidate::from_sdp_string(&format!("candidate:{candidate}")));
            return false;
        }
        // The checks of the browser show the address behind such a name.
        !candidate.contains(".local ")
    });
    (kept.collect(), later)
}

fn start(
    rtc: Rtc,
    wire: Wire,
    later: Vec<Candidate>,
    mid: Option<Mid>,
    sound: (Audio, Outgoing),
) -> Call {
    Call::start(sound, move |line| Session { rtc, wire, later, line, mid }.run())
}

struct Session {
    rtc: Rtc,
    wire: Wire,
    later: Vec<Candidate>,
    line: Line,
    /// `str0m` tells it only to the side that answers.
    mid: Option<Mid>,
}

impl Session {
    async fn run(mut self) -> Result<()> {
        let started = Instant::now();
        while self.rtc.is_alive() {
            let mut wake_at = self.drain().await?;
            if self.later.is_empty() {
            } else if started.elapsed() > LOCAL_FIRST {
                for candidate in self.later.drain(..) {
                    self.rtc.add_remote_candidate(candidate);
                }
                self.rtc.handle_input(Input::Timeout(Instant::now()))?;
                continue;
            } else {
                wake_at = wake_at.min(started + LOCAL_FIRST);
            }
            if *self.line.state.borrow() == State::Connecting && started.elapsed() > SETUP_TIMEOUT {
                bail!("no connection after {SETUP_TIMEOUT:?}");
            }
            tokio::select! {
                () = Line::ended(&mut self.line.end) => {
                    // Tells the browser. The message channel should do so too, as this can get lost.
                    self.rtc.close()?;
                    self.drain().await?;
                    self.wire.flush().await;
                    return Ok(());
                }
                packet = self.line.outgoing.next() => self.send(packet.context("no sound")?),
                packet = self.wire.receive() => self.receive(packet?)?,
                () = sleep_until(wake_at.into()) => {}
            }
            self.rtc.handle_input(Input::Timeout(Instant::now()))?;
        }
        Ok(())
    }

    fn send(&mut self, packet: Packet) {
        // Sound from before the connection is old. The other side should not get it.
        let Some(mid) = self.mid.filter(|_| self.rtc.is_connected()) else { return };
        let opus = self.rtc.codec_config().find(|params| params.spec().codec == Codec::Opus);
        let Some(pt) = opus.map(|params| params.pt()) else { return };
        let mut api = self.rtc.direct_api();
        let Some(stream) = api.stream_tx_by_mid(mid, None) else { return };
        let time = packet.timestamp as u32;
        stream.write_rtp(RtpWrite::new(
            pt,
            packet.sequence.into(),
            time,
            Instant::now(),
            packet.opus,
        ));
    }

    fn receive(&mut self, packet: Datagram) -> Result<()> {
        // Anyone can send junk to the port, so a parse error is not fatal.
        let Ok(contents) = packet.data.as_slice().try_into() else { return Ok(()) };
        let receive =
            Receive { proto: Protocol::Udp, source: packet.from, destination: packet.to, contents };
        let input = Input::Receive(Instant::now(), receive);
        if self.rtc.accepts(&input) {
            self.rtc.handle_input(input)?;
        }
        Ok(())
    }

    /// Runs `str0m` until it has nothing more to say. Returns when to call it again.
    async fn drain(&mut self) -> Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(out) => {
                    let data = out.contents.to_vec();
                    self.wire.send(Datagram { from: out.source, to: out.destination, data }).await;
                }
                Output::Event(event) => self.event(event),
            }
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Connected => {
                tracing::info!("webrtc: connected");
                self.line.state.send_replace(State::Connected);
            }
            Event::MediaAdded(media) if media.kind == MediaKind::Audio => {
                self.mid = Some(media.mid)
            }
            Event::RtpPacket(packet) => self.line.audio.receive(Packet {
                sequence: *packet.seq_no,
                timestamp: packet.time.numer(),
                opus: packet.payload.to_vec(),
            }),
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                tracing::info!("webrtc: nothing comes through");
                self.rtc.disconnect();
            }
            Event::PeerStats(stats) => {
                if let Some(pair) = stats.selected_candidate_pair {
                    tracing::debug!("{} <-> {}", pair.local.addr, pair.remote.addr);
                }
            }
            _ => {}
        }
    }
}

struct Datagram {
    from: SocketAddr,
    to: SocketAddr,
    data: Vec<u8>,
}

/// One UDP socket for each network of the computer.
struct Wire {
    sockets: Vec<(SocketAddr, Arc<UdpSocket>)>,
    received: mpsc::Receiver<Datagram>,
    incoming: Delay<Datagram>,
    outgoing: Delay<Datagram>,
}

impl Wire {
    async fn open(impairment: Impairment) -> Result<Self> {
        let (tx, received) = mpsc::channel(1024);
        let mut sockets = Vec::new();
        for network in if_addrs::get_if_addrs()? {
            if network.is_loopback() || network.is_link_local() {
                continue;
            }
            let Ok(socket) = UdpSocket::bind((network.ip(), 0)).await else { continue };
            let local = socket.local_addr()?;
            let socket = Arc::new(socket);
            tokio::spawn(read(socket.clone(), local, tx.clone()));
            sockets.push((local, socket));
        }
        let (incoming, outgoing) = (Delay::new(impairment), Delay::new(impairment));
        Ok(Self { sockets, received, incoming, outgoing })
    }

    async fn send(&mut self, datagram: Datagram) {
        self.outgoing.push(datagram);
        self.send_due().await;
    }

    async fn send_due(&mut self) {
        while let Some(Datagram { from, to, data }) = self.outgoing.pop() {
            if let Some((_, socket)) = self.sockets.iter().find(|(local, _)| *local == from) {
                let _ = socket.send_to(&data, to).await;
            }
        }
    }

    async fn flush(&mut self) {
        while let Some(at) = self.outgoing.next_at() {
            sleep_until(at.into()).await;
            self.send_due().await;
        }
    }

    /// Safe to drop while it waits.
    async fn receive(&mut self) -> Result<Datagram> {
        loop {
            self.send_due().await;
            if let Some(datagram) = self.incoming.pop() {
                return Ok(datagram);
            }
            let due =
                [self.incoming.next_at(), self.outgoing.next_at()].into_iter().flatten().min();
            tokio::select! {
                datagram = self.received.recv() => {
                    self.incoming.push(datagram.context("no network")?);
                }
                () = sleep_until(due.unwrap_or_else(Instant::now).into()), if due.is_some() => {}
            }
        }
    }
}

/// Ends when the call has ended.
async fn read(socket: Arc<UdpSocket>, to: SocketAddr, tx: mpsc::Sender<Datagram>) {
    let mut buffer = vec![0; 2048];
    loop {
        let received = tokio::select! {
            received = socket.recv_from(&mut buffer) => received,
            () = tx.closed() => return,
        };
        // Windows reports here that an earlier packet was refused. The socket still works.
        let Ok((len, from)) = received else { continue };
        if tx.send(Datagram { from, to, data: buffer[..len].to_vec() }).await.is_err() {
            return;
        }
    }
}

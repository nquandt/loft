//! One call, as `createCall` in call.js does it. One task owns everything about it, and all that
//! happens comes in as [`Input`].

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use libwebrtc::{
    MediaType,
    ice_candidate::IceCandidate,
    media_stream_track::MediaStreamTrack,
    peer_connection::{
        AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState, SignalingState,
    },
    peer_connection_factory::{
        IceServer, PeerConnectionFactory, RtcConfiguration, native::PeerConnectionFactoryExt,
    },
    rtp_transceiver::{RtpTransceiver, RtpTransceiverDirection, RtpTransceiverInit},
    session_description::{SdpType, SessionDescription},
    stats::RtcStats,
    video_source::{VideoResolution, native::NativeVideoSource},
};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::{
    picture::{Seen, Shows, Source},
    sdp,
    sound::Sound,
};

const RING: Duration = Duration::from_secs(45);
const FIRST_DIRECT: Duration = Duration::from_millis(1500);
const DIRECT_AGAIN: Duration = Duration::from_millis(300);
const DEAF_AFTER: Duration = Duration::from_secs(1);
const RETRY_DIRECT: Duration = Duration::from_secs(10);
const LOST: Duration = Duration::from_secs(20);
const RELAY_HEARD: Duration = Duration::from_millis(300);
/// In the number of a relay frame: the sender hears nothing on the direct path.
const DEAF: u32 = 0x8000_0000;

#[derive(Clone)]
pub struct Options {
    pub stun: Vec<String>,
    /// What this side sends its pictures with, such as "AV1". The other side's first one if none.
    pub codec: Option<String>,
    /// A browser without a microphone hides its addresses behind names like `<id>.local`. To look
    /// one up can make macOS ask about the local network, so tests leave them out: this side's own
    /// addresses are enough.
    pub look_up_names: bool,
    /// Never connects directly. For tests of the relay.
    pub no_direct: bool,
}

pub enum Do {
    Ring,
    Answer,
    HangUp,
    Mute(bool),
    Show(Shows),
    RestartIce,
}

pub enum Input {
    Signal(Value),
    /// From the relay.
    Frame(Vec<u8>),
    Do(Do),
    Rtc(String, Rtc),
    Voice(Vec<u8>),
}

pub enum Rtc {
    Candidate(Value),
    State,
    Track(MediaStreamTrack),
}

pub enum Output {
    Signal(Value),
    Frame(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Calling,
    Ringing,
    Connecting,
    Talking,
}

struct Now {
    id: String,
    phase: Phase,
    /// Whoever answered makes the offers.
    offers: bool,
    again: bool,
    pc: Option<PeerConnection>,
    waiting: Vec<Value>,
    muted: bool,
    peer_mic: bool,
    told: bool,
    theirs: String,
    shows: Shows,
    source: Option<Source>,
    video: Option<RtpTransceiver>,
    since: Instant,
    answered: Option<Instant>,
    direct_after: Option<Duration>,
    heard: Instant,
    relayed: Option<Instant>,
    unheard: Option<Instant>,
    no_direct: Option<Instant>,
    tried: Instant,
    arrived: Instant,
    packets: u64,
    deaf: bool,
    frames: u32,
    newest: Option<u32>,
    relay_received: u32,
    offers_made: u32,
    numbers: Value,
}

pub struct Call {
    factory: PeerConnectionFactory,
    options: Options,
    sound: Sound,
    seen: Seen,
    input: UnboundedSender<Input>,
    output: UnboundedSender<Output>,
    now: Option<Now>,
    reason: Option<String>,
    look: Arc<Mutex<Value>>,
    ticks: u32,
}

pub struct Handle {
    pub input: UnboundedSender<Input>,
    pub output: UnboundedReceiver<Output>,
    /// What a person would see, and more for tests.
    pub look: Arc<Mutex<Value>>,
}

/// Runs until the handle is dropped.
pub fn start(options: Options, sound: Sound, seen: Seen, factory: PeerConnectionFactory) -> Handle {
    let (input, mut inputs) = unbounded_channel();
    let (output, outputs) = unbounded_channel();
    let look = Arc::new(Mutex::new(json!({ "phase": "idle" })));
    let voice = input.downgrade();
    sound.on_packet(move |packet| {
        if let Some(input) = voice.upgrade() {
            input.send(Input::Voice(packet)).ok();
        }
    });
    let weak = input.clone();
    let mut call = Call {
        factory,
        options,
        sound,
        seen,
        input: weak,
        output,
        now: None,
        reason: None,
        look: look.clone(),
        ticks: 0,
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            let result = tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => call.take(input).await,
                    None => break,
                },
                _ = tick.tick() => {
                    if call.output.is_closed() {
                        break;
                    }
                    call.tick().await
                }
            };
            if let Err(error) = result {
                eprintln!("call: {error:#}");
                call.end(Some("failed"), Some("failed"));
            }
            call.publish();
        }
        call.end(None, None);
    });
    Handle { input, output: outputs, look }
}

impl Call {
    fn send(&self, kind: &str, more: Value) {
        let Some(now) = &self.now else { return };
        let mut message = json!({ "kind": kind, "call": now.id });
        if let (Some(message), Value::Object(more)) = (message.as_object_mut(), more) {
            message.extend(more);
        }
        self.output.send(Output::Signal(message)).ok();
    }

    fn begin(&mut self, id: String, phase: Phase) {
        self.reason = None;
        let time = Instant::now();
        self.now = Some(Now {
            id,
            phase,
            offers: false,
            again: false,
            pc: None,
            waiting: vec![],
            muted: false,
            peer_mic: true,
            told: false,
            theirs: "none".into(),
            shows: Shows::None,
            source: None,
            video: None,
            since: time,
            answered: None,
            direct_after: None,
            heard: time,
            relayed: None,
            unheard: None,
            no_direct: None,
            tried: time,
            arrived: time,
            packets: 0,
            deaf: false,
            frames: 0,
            newest: None,
            relay_received: 0,
            offers_made: 0,
            numbers: Value::Null,
        });
    }

    fn end(&mut self, why: Option<&str>, tell: Option<&str>) {
        if self.now.is_none() {
            return;
        }
        if let Some(tell) = tell {
            self.send("end", json!({ "reason": tell }));
        }
        self.reason = why.map(String::from);
        self.sound.stop();
        self.seen.stop();
        let now = self.now.take().expect("checked above");
        drop(now.source);
        if let Some(pc) = now.pc {
            // They hold a sender to this task.
            pc.on_ice_candidate(None);
            pc.on_connection_state_change(None);
            pc.on_track(None);
            pc.close();
        }
    }

    async fn take(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Do(what) => self.act(what).await,
            Input::Signal(message) => self.signal(message).await,
            Input::Frame(bytes) => {
                self.frame(&bytes);
                Ok(())
            }
            Input::Voice(opus) => {
                let works = self.now.as_ref().is_some_and(works);
                let Some(now) = &mut self.now else { return Ok(()) };
                let mut frame = tag(&now.id).to_vec();
                let number = now.frames | if works { 0 } else { DEAF };
                now.frames += 1;
                frame.extend(number.to_be_bytes());
                frame.extend(opus);
                self.output.send(Output::Frame(frame)).ok();
                Ok(())
            }
            Input::Rtc(id, event) => {
                if self.now.as_ref().is_none_or(|now| now.id != id) {
                    return Ok(());
                }
                match event {
                    Rtc::Candidate(candidate) => {
                        self.send("candidate", json!({ "candidate": candidate }))
                    }
                    Rtc::State => self.state_changed(),
                    Rtc::Track(MediaStreamTrack::Audio(track)) => self.sound.hear(track),
                    Rtc::Track(MediaStreamTrack::Video(track)) => self.seen.watch(track),
                }
                Ok(())
            }
        }
    }

    async fn act(&mut self, what: Do) -> Result<()> {
        match what {
            Do::Ring if self.now.is_none() => {
                let id = libwebrtc::native::create_random_uuid().replace('-', "").to_lowercase();
                self.begin(id, Phase::Calling);
                self.send("ring", json!({ "peer": "desktop" }));
            }
            Do::Answer => {
                if self.now.as_ref().is_some_and(|now| now.phase == Phase::Ringing) {
                    self.connect(true)?;
                    self.offer().await?;
                }
            }
            Do::HangUp => {
                let ringing = self.now.as_ref().is_some_and(|now| now.phase == Phase::Ringing);
                self.end(None, Some(if ringing { "declined" } else { "hung up" }));
            }
            Do::Mute(on) => {
                let Some(now) = &mut self.now else { return Ok(()) };
                now.muted = on;
                self.sound.mute(on);
                self.send("mic", json!({ "on": !on }));
            }
            Do::Show(shows) => self.show(shows)?,
            Do::RestartIce => {
                if let Some(Now { pc: Some(pc), offers: true, .. }) = &self.now {
                    pc.restart_ice();
                    self.offer().await?;
                }
            }
            Do::Ring => {}
        }
        Ok(())
    }

    fn connect(&mut self, offers: bool) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let time = Instant::now();
        now.phase = Phase::Connecting;
        now.offers = offers;
        now.answered = Some(time);
        (now.heard, now.tried, now.no_direct) = (time, time, Some(time));
        let servers = self.options.stun.iter().map(|url| IceServer {
            urls: vec![url.clone()],
            username: String::new(),
            password: String::new(),
        });
        let mut config = RtcConfiguration::default();
        config.ice_servers = servers.collect();
        let pc = self.factory.create_peer_connection(config).context("make the connection")?;
        let tell = {
            let (input, id) = (self.input.clone(), now.id.clone());
            move |event| {
                input.send(Input::Rtc(id.clone(), event)).ok();
            }
        };
        let say = tell.clone();
        pc.on_ice_candidate(Some(Box::new(move |it| {
            let candidate = json!({
                "candidate": it.candidate(), "sdpMid": it.sdp_mid(), "sdpMLineIndex": it.sdp_mline_index(),
            });
            say(Rtc::Candidate(candidate));
        })));
        let say = tell.clone();
        pc.on_connection_state_change(Some(Box::new(move |_| say(Rtc::State))));
        pc.on_track(Some(Box::new(move |event| tell(Rtc::Track(event.track)))));
        let voice = self.sound.start(&self.factory)?;
        pc.add_track(voice.into(), &["loft"]).context("add the voice")?;
        now.pc = Some(pc);
        Ok(())
    }

    /// Only the one who answered makes offers, so two never cross.
    async fn offer(&mut self) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let Some(pc) = &now.pc else { return Ok(()) };
        now.again = pc.signaling_state() != SignalingState::Stable;
        if now.again {
            return Ok(());
        }
        // The default would turn "send and receive" into "send only".
        let options = OfferOptions {
            offer_to_receive_audio: None,
            offer_to_receive_video: None,
            ..Default::default()
        };
        let offer = pc.create_offer(options).await.context("make an offer")?;
        let text = offer.to_string();
        pc.set_local_description(offer).await.context("take my offer")?;
        now.offers_made += 1;
        self.send("offer", json!({ "sdp": text }));
        Ok(())
    }

    async fn signal(&mut self, message: Value) -> Result<()> {
        let text = |name: &str| message[name].as_str().unwrap_or_default().to_string();
        let (kind, id) = (text("kind"), text("call"));
        if kind == "ring" {
            match &self.now {
                None => self.begin(id, Phase::Ringing),
                Some(now) if now.id == id => {}
                // Two people who call each other at once: only in the real version.
                Some(_) => {
                    let busy = json!({ "kind": "end", "call": id, "reason": "busy" });
                    self.output.send(Output::Signal(busy)).ok();
                }
            }
            return Ok(());
        }
        let Some(now) = self.now.as_mut().filter(|now| now.id == id) else {
            if kind != "end" {
                let lost = json!({ "kind": "end", "call": id, "reason": "lost" });
                self.output.send(Output::Signal(lost)).ok();
            }
            return Ok(());
        };
        match kind.as_str() {
            "end" => {
                let reason = text("reason");
                let missed =
                    now.phase == Phase::Ringing && ["hung up", "no answer"].contains(&&*reason);
                self.end(Some(if missed { "missed" } else { &reason }), None);
            }
            "mic" => now.peer_mic = message["on"].as_bool().unwrap_or(true),
            "ping" => self.send("pong", json!({ "number": message["number"] })),
            "picture" => {
                now.theirs = text("shows");
                now.told = true;
                if now.offers && now.video.is_none() {
                    let pc = now.pc.as_ref().context("a picture before the call")?;
                    let init = RtpTransceiverInit {
                        direction: RtpTransceiverDirection::SendRecv,
                        stream_ids: vec!["loft".into()],
                        send_encodings: vec![Default::default()],
                    };
                    let video = pc.add_transceiver_for_media(MediaType::Video, init);
                    now.video = Some(video.context("add the pictures")?);
                    self.offer().await?;
                }
            }
            "offer" => self.offered(text("sdp")).await?,
            "answer" if now.offers => {
                let sdp = text("sdp");
                self.set_remote(SdpType::Answer, &sdp).await?;
                if self.now.as_ref().is_some_and(|now| now.again) {
                    self.offer().await?;
                }
            }
            "candidate" => {
                let candidate = message["candidate"].clone();
                match &now.pc {
                    Some(pc) if pc.current_remote_description().is_some() => {
                        add_candidate(pc, &candidate, &self.options).await
                    }
                    _ => now.waiting.push(candidate),
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn offered(&mut self, theirs: String) -> Result<()> {
        if self.now.as_ref().is_some_and(|now| now.phase == Phase::Calling) {
            self.connect(false)?;
        }
        let Some(Now { offers: false, pc: Some(pc), .. }) = &self.now else { return Ok(()) };
        let pc = pc.clone();
        self.set_remote(SdpType::Offer, &theirs).await?;
        let Some(now) = &mut self.now else { return Ok(()) };
        let video = pc
            .transceivers()
            .into_iter()
            .find(|it| matches!(it.receiver().track(), Some(MediaStreamTrack::Video(_))));
        if let (None, Some(video)) = (&now.video, video) {
            // The bindings cannot set a direction. But a track makes "receive only" into both.
            pc.add_track(no_picture(&self.factory), &["loft"]).context("answer the pictures")?;
            now.video = Some(video);
        }
        let answer = pc.create_answer(AnswerOptions::default()).await.context("make an answer")?;
        // The other side keeps its own order of codecs.
        let text = sdp::order_like(&answer.to_string(), &theirs);
        pc.set_local_description(answer).await.context("take my answer")?;
        self.send("answer", json!({ "sdp": text }));
        if let Some(now) = self.now.as_mut().filter(|now| !now.told) {
            now.told = true;
            self.tell_picture();
        }
        Ok(())
    }

    async fn set_remote(&mut self, kind: SdpType, sdp: &str) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let Some(pc) = &now.pc else { return Ok(()) };
        let sdp = match &self.options.codec {
            Some(codec) => sdp::prefer(sdp, codec),
            None => sdp.to_string(),
        };
        let description = SessionDescription::parse(&sdp, kind).context("read a description")?;
        pc.set_remote_description(description).await.context("take a description")?;
        for candidate in std::mem::take(&mut now.waiting) {
            add_candidate(pc, &candidate, &self.options).await;
        }
        Ok(())
    }

    fn tell_picture(&self) {
        let Some(now) = &self.now else { return };
        if now.told {
            self.send("picture", json!({ "shows": now.shows.name() }));
        }
    }

    fn show(&mut self, shows: Shows) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let Some(video) = now.video.clone().filter(ready) else { return Ok(()) };
        now.source = None;
        now.shows = shows;
        let sender = video.sender();
        if shows == Shows::None {
            sender.set_track(Some(no_picture(&self.factory)))?;
        } else {
            let source = Source::start(shows)?;
            let track = self.factory.create_video_track("picture", source.native());
            sender.set_track(Some(track.into()))?;
            let mut how = sender.parameters();
            for it in &mut how.encodings {
                it.max_bitrate = Some(if shows.is_screen() { 5_000_000 } else { 2_500_000 });
            }
            sender.set_parameters(how).context("set the bit rate")?;
            now.source = Some(source);
        }
        self.tell_picture();
        Ok(())
    }

    fn state_changed(&mut self) {
        let Some(now) = &mut self.now else { return };
        if connected(now) {
            now.arrived = Instant::now();
            now.deaf = false;
            now.direct_after = now.direct_after.or(now.answered.map(|it| it.elapsed()));
        } else {
            now.no_direct.get_or_insert_with(Instant::now);
        }
    }

    fn frame(&mut self, bytes: &[u8]) {
        let Some(now) = &mut self.now else { return };
        if bytes.len() <= 8 || bytes[..4] != tag(&now.id) {
            return;
        }
        if !matches!(now.phase, Phase::Connecting | Phase::Talking) {
            return;
        }
        let word = u32::from_be_bytes(bytes[4..8].try_into().expect("4 bytes"));
        if word & DEAF != 0 {
            now.unheard = Some(Instant::now());
        }
        let number = word & !DEAF;
        if now.newest.is_some_and(|newest| number <= newest) {
            return;
        }
        now.newest = Some(number);
        now.relay_received += 1;
        (now.relayed, now.heard) = (Some(Instant::now()), Instant::now());
        self.sound.relayed(number, &bytes[8..]);
    }

    async fn tick(&mut self) -> Result<()> {
        self.ticks += 1;
        let Some(now) = &mut self.now else { return Ok(()) };
        if matches!(now.phase, Phase::Calling | Phase::Ringing) {
            if now.since.elapsed() > RING {
                let tell = (now.phase == Phase::Calling).then_some("no answer");
                self.end(Some("no answer"), tell);
            }
            return Ok(());
        }
        let Some(pc) = now.pc.clone() else { return Ok(()) };
        if self.ticks % 3 == 0 && connected(now) {
            let packets = audio_packets(&pc.get_stats().await?);
            if packets != now.packets || !now.peer_mic {
                now.arrived = Instant::now();
            }
            now.packets = packets;
            now.deaf = now.arrived.elapsed() > DEAF_AFTER;
        }
        if self.ticks % 10 == 0 {
            now.numbers = numbers(&pc.get_stats().await?);
        }
        let direct = works(now) && !self.options.no_direct;
        if direct {
            now.heard = Instant::now();
        }
        let mut restart = false;
        if connected(now) {
            now.no_direct = None;
        } else {
            let since = *now.no_direct.get_or_insert_with(Instant::now);
            if now.offers && since.max(now.tried).elapsed() > RETRY_DIRECT {
                now.tried = Instant::now();
                restart = true;
            }
        }
        if now.heard.elapsed() > LOST {
            self.end(Some("lost"), Some("lost"));
            return Ok(());
        }
        let wait = if now.phase == Phase::Talking { DIRECT_AGAIN } else { FIRST_DIRECT };
        let hears_relay = recent(now.relayed);
        let gone = now.deaf || now.no_direct.is_some_and(|it| it.elapsed() > wait);
        self.sound.route(hears_relay, (!direct && gone) || recent(now.unheard));
        if now.phase == Phase::Connecting && (connected(now) || hears_relay) {
            now.phase = Phase::Talking;
        }
        if restart {
            pc.restart_ice();
            self.offer().await?;
        }
        Ok(())
    }

    fn publish(&self) {
        let look = match &self.now {
            None => json!({ "phase": "idle", "reason": self.reason }),
            Some(now) => json!({
                "phase": format!("{:?}", now.phase).to_lowercase(),
                "path": if works(now) && !recent(now.relayed) { "direct" } else { "relay" },
                "peerMic": now.peer_mic, "muted": now.muted, "theirs": now.theirs,
                "shows": now.shows.name(), "canVideo": now.video.as_ref().is_some_and(ready),
                "connected": connected(now), "deaf": now.deaf, "relayReceived": now.relay_received,
                "relaySent": now.frames, "offersMade": now.offers_made,
                "numbers": now.numbers, "directAfterMs": now.direct_after.map(|it| it.as_millis() as u64),
            }),
        };
        *self.look.lock().expect("poisoned") = look;
    }
}

/// `set_track(None)` crashes: the C++ side of the bindings reads the null pointer. So this
/// track, whose source never has a picture, stands for none. An ordinary source without
/// pictures would send black ones.
fn no_picture(factory: &PeerConnectionFactory) -> MediaStreamTrack {
    let source = NativeVideoSource::new_encoded(VideoResolution { width: 0, height: 0 });
    factory.create_video_track("none", source).into()
}

async fn add_candidate(pc: &PeerConnection, candidate: &Value, options: &Options) {
    let line = candidate["candidate"].as_str().unwrap_or_default();
    let name = line.split(' ').nth(4).is_some_and(|address| address.ends_with(".local"));
    if line.is_empty() || options.no_direct || (name && !options.look_up_names) {
        return;
    }
    let mid = candidate["sdpMid"].as_str().unwrap_or_default();
    let index = candidate["sdpMLineIndex"].as_i64().unwrap_or_default() as i32;
    // One that this side does not know is no reason to stop.
    let result = match IceCandidate::parse(mid, index, line) {
        Ok(candidate) => pc.add_ice_candidate(candidate).await.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = result {
        eprintln!("candidate: {error}");
    }
}

fn ready(video: &RtpTransceiver) -> bool {
    video.current_direction() == Some(RtpTransceiverDirection::SendRecv)
}

fn connected(now: &Now) -> bool {
    now.pc.as_ref().is_some_and(|pc| pc.connection_state() == PeerConnectionState::Connected)
}

fn works(now: &Now) -> bool {
    connected(now) && !now.deaf
}

fn recent(time: Option<Instant>) -> bool {
    time.is_some_and(|time| time.elapsed() < RELAY_HEARD)
}

fn audio_packets(stats: &[RtcStats]) -> u64 {
    let count = stats.iter().find_map(|it| match it {
        RtcStats::InboundRtp(it) if it.stream.kind == "audio" => Some(it.received.packets_received),
        _ => None,
    });
    count.unwrap_or_default()
}

/// What libWebRTC counts, as far as tests need it.
fn numbers(stats: &[RtcStats]) -> Value {
    let codec = |id: &str| {
        stats.iter().find_map(|it| match it {
            RtcStats::Codec(it) if it.rtc.id == id => Some(it.codec.mime_type.clone()),
            _ => None,
        })
    };
    let mut numbers = json!({});
    for it in stats {
        match it {
            RtcStats::InboundRtp(it) if it.stream.kind == "video" => {
                numbers["seeing"] = json!({
                    "codec": codec(&it.stream.codec_id), "decoder": it.inbound.decoder_implementation,
                    "hardware": it.inbound.power_efficient_decoder, "frames": it.inbound.frames_decoded,
                    "dropped": it.inbound.frames_dropped, "decodeTime": it.inbound.total_decode_time,
                    "bytes": it.inbound.bytes_received, "freezes": it.inbound.freeze_count,
                });
            }
            RtcStats::OutboundRtp(it) if it.stream.kind == "video" => {
                numbers["showing"] = json!({
                    "codec": codec(&it.stream.codec_id), "encoder": it.outbound.encoder_implementation,
                    "hardware": it.outbound.power_efficient_encoder, "frames": it.outbound.frames_encoded,
                    "encodeTime": it.outbound.total_encode_time, "bytes": it.sent.bytes_sent,
                    "width": it.outbound.frame_width, "height": it.outbound.frame_height,
                    "limit": format!("{:?}", it.outbound.quality_limitation_reason),
                });
            }
            RtcStats::InboundRtp(it) if it.stream.kind == "audio" => {
                numbers["hearing"] = json!({
                    "packets": it.received.packets_received, "lost": it.received.packets_lost,
                    "concealed": it.inbound.concealed_samples, "samples": it.inbound.total_samples_received,
                    "waited": it.inbound.jitter_buffer_delay, "count": it.inbound.jitter_buffer_emitted_count,
                });
            }
            _ => {}
        }
    }
    numbers
}

/// Enough of the call id to drop frames of an earlier call.
fn tag(id: &str) -> [u8; 4] {
    std::array::from_fn(|i| {
        id.get(i * 2..i * 2 + 2).and_then(|hex| u8::from_str_radix(hex, 16).ok()).unwrap_or(0)
    })
}

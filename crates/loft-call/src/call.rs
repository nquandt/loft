//! One call at a time, as `createCall` in `call.js` does it. One task owns everything about it,
//! and all that happens comes in as [`Input`].

use std::time::{Duration, Instant, SystemTime};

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
    rtp_transceiver::RtpTransceiver,
    session_description::{SdpType, SessionDescription},
    stats::{IceCandidatePairState, InboundRtpStats, RtcStats},
    video_source::{VideoResolution, native::NativeVideoSource},
};
use loft_net::{CallId, CallSignal};
use serde_json::{Value, json};
use tokio::{
    sync::mpsc::{UnboundedReceiver, WeakUnboundedSender},
    time::MissedTickBehavior,
};

use crate::{
    Action, Heard, Numbers, Options, Peer, Phase, PictureNumbers, Say, Shows, State, no_ffmpeg,
    permission,
    picture::{See, Watch},
    sound::{Bell, Voice},
};

const TICK: Duration = Duration::from_millis(100);
// The same times as `LIMITS` in call.js.
const RING: Duration = Duration::from_secs(45);
/// From the answer to the use of the relay. Most direct paths are there in a second.
const FIRST_DIRECT: Duration = Duration::from_millis(1500);
/// During a call, once libWebRTC says that the path is gone. That takes it about 5 seconds.
const DIRECT_AGAIN: Duration = Duration::from_millis(300);
/// So this side counts the packets itself. This long without one means the same.
const DEAF_AFTER: Duration = Duration::from_secs(1);
const RETRY_DIRECT: Duration = Duration::from_secs(10);
const LOST: Duration = Duration::from_secs(20);
const RELAY_HEARD: Duration = Duration::from_millis(300);
/// How long the reason for the end stays on the screen.
const SHOW_END: Duration = Duration::from_secs(6);
/// The highest bit of a frame number: the sender hears nothing on the direct path.
const DEAF: u32 = 0x8000_0000;

pub(crate) enum Input {
    Act(Action),
    Hear(Heard),
    /// The microphone and the speaker of this call run, or not.
    Opened(u64, Result<Voice>),
    /// Opus for the relay.
    Frame(u64, Vec<u8>),
    Rtc(u64, Rtc),
}

pub(crate) enum Rtc {
    Candidate(Value),
    State,
    Track(MediaStreamTrack),
}

struct Now {
    id: CallId,
    /// Unlike the id, it never changes and belongs only to this side.
    turn: u64,
    peer: Peer,
    phase: Phase,
    voice: Option<Voice>,
    /// The microphone is on its way.
    opening: bool,
    /// The person said yes.
    accepted: bool,
    /// Whoever answered makes the offers, so two offers never cross.
    offers: bool,
    again: bool,
    pc: Option<PeerConnection>,
    /// An offer that came before the microphone was open.
    offer: Option<String>,
    waiting: Vec<String>,
    muted: bool,
    paused: bool,
    peer_mic: bool,
    they_show: Shows,
    /// The other side knows that this one can do pictures.
    told: bool,
    /// The line for pictures of both sides. It stays, and they come and go without an offer.
    video: Option<NativeVideoSource>,
    watch: Option<Watch>,
    since: Instant,
    talks: Option<Instant>,
    /// The last time that this side heard anything of the other one.
    heard: Instant,
    relayed: Option<Instant>,
    /// The other side said that it is deaf on the direct path.
    unheard: Option<Instant>,
    no_direct: Option<Instant>,
    tried: Instant,
    arrived: Instant,
    packets: u64,
    deaf: bool,
    frames: u32,
    newest: Option<u32>,
    relay_came: u64,
    relay_missing: u64,
    numbers: Numbers,
    counted: Counted,
    counted_video: Option<(Instant, Seen)>,
    ping: Option<(u32, Instant)>,
    relay_trip: Option<f64>,
}

/// Counters at the last look.
#[derive(Clone, Copy, Default)]
struct Counted {
    came: u64,
    lost: i64,
    waited: f64,
    played: u64,
}

/// The same for pictures.
#[derive(Clone, Copy, Default)]
struct Seen {
    stream: Counted,
    size: (u32, u32),
    frames: u64,
    bytes: u64,
}

struct Call {
    options: Options,
    inputs: WeakUnboundedSender<Input>,
    say: Box<dyn Fn(Say) + Send>,
    show: Box<dyn Fn(Option<State>) + Send>,
    see: See,
    factory: Option<PeerConnectionFactory>,
    now: Option<Now>,
    bell: Option<Bell>,
    /// The last call, while its end is on the screen.
    ended: Option<(State, Instant)>,
    shown: Option<State>,
    wants_numbers: bool,
    turns: u64,
    ticks: u32,
    /// By the clock on the wall, which also runs while the computer sleeps.
    ticked: SystemTime,
}

pub(crate) async fn run(
    options: Options,
    inputs: WeakUnboundedSender<Input>,
    mut receive: UnboundedReceiver<Input>,
    say: Box<dyn Fn(Say) + Send>,
    show: Box<dyn Fn(Option<State>) + Send>,
    see: See,
) {
    let mut call = Call {
        options,
        inputs,
        say,
        show,
        see,
        factory: None,
        now: None,
        bell: None,
        ended: None,
        shown: None,
        wants_numbers: false,
        turns: 0,
        ticks: 0,
        ticked: SystemTime::now(),
    };
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        // Without a call there is nothing to do but wait.
        let idle = call.now.is_none() && call.ended.is_none();
        let result = tokio::select! {
            input = receive.recv() => match input {
                Some(input) => call.take(input).await,
                None => break,
            },
            _ = tick.tick(), if !idle => call.tick().await,
        };
        if let Err(error) = result {
            log::error!("call: {error:#}");
            call.end(Some("failed"), Some("failed"));
        }
        call.publish();
    }
    call.end(None, Some("hung up"));
}

impl Call {
    fn say(&self, signal: CallSignal) {
        if let Some(now) = &self.now {
            (self.say)(Say::Signal { call: now.id, signal });
        }
    }

    fn begin(&mut self, id: CallId, phase: Phase, peer: Peer) {
        self.ended = None;
        self.turns += 1;
        self.ticked = SystemTime::now();
        let time = Instant::now();
        self.now = Some(Now {
            id,
            turn: self.turns,
            peer,
            phase,
            voice: None,
            opening: false,
            accepted: false,
            offers: false,
            again: false,
            pc: None,
            offer: None,
            waiting: vec![],
            muted: false,
            paused: false,
            peer_mic: true,
            they_show: Shows::Nothing,
            told: false,
            video: None,
            watch: None,
            since: time,
            talks: None,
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
            relay_came: 0,
            relay_missing: 0,
            numbers: Numbers::default(),
            counted: Counted::default(),
            counted_video: None,
            ping: None,
            relay_trip: None,
        });
    }

    /// `why` is for this person and `tell` for the other side.
    fn end(&mut self, why: Option<&str>, tell: Option<&str>) {
        let Some(now) = self.now.take() else { return };
        if let Some(reason) = tell {
            let signal = CallSignal::End(reason.into());
            (self.say)(Say::Signal { call: now.id, signal });
        }
        if let Some(why) = why {
            let state = State { phase: Phase::Ended(why.into()), ..state(&now, false) };
            self.ended = Some((state, Instant::now()));
        }
        if let Some(pc) = &now.pc {
            pc.on_ice_candidate(None);
            pc.on_connection_state_change(None);
            pc.on_track(None);
            pc.close();
        }
        // It would go on working for nothing. The next call makes a new one.
        drop(now);
        self.factory = None;
    }

    async fn take(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Act(action) => self.act(action),
            Input::Hear(Heard::Rings { peer, call }) => {
                self.rung(call, peer);
                Ok(())
            }
            Input::Hear(Heard::Signal { call, signal }) => self.signal(call, signal).await,
            Input::Hear(Heard::Voice(frame)) => {
                self.frame(&frame);
                Ok(())
            }
            Input::Opened(turn, voice) => self.opened(turn, voice).await,
            Input::Frame(turn, opus) => {
                let Some(now) = self.now.as_mut().filter(|now| now.turn == turn) else {
                    return Ok(());
                };
                let number = now.frames | if works(now) { 0 } else { DEAF };
                now.frames += 1;
                let frame = [&now.id[..4], &number.to_be_bytes(), &opus].concat();
                (self.say)(Say::Voice(frame));
                Ok(())
            }
            Input::Rtc(turn, event) => {
                let Some(now) = self.now.as_mut().filter(|now| now.turn == turn) else {
                    return Ok(());
                };
                match event {
                    Rtc::Candidate(it) => self.say(CallSignal::Candidate(it.to_string())),
                    Rtc::State => {
                        if connected(now) {
                            now.arrived = Instant::now();
                            now.deaf = false;
                        } else {
                            now.no_direct.get_or_insert_with(Instant::now);
                        }
                    }
                    Rtc::Track(MediaStreamTrack::Audio(track)) => {
                        if let Some(voice) = &mut now.voice {
                            voice.hear(track);
                        }
                    }
                    Rtc::Track(MediaStreamTrack::Video(track)) => {
                        now.watch = Some(Watch::start(track, self.see.clone()));
                    }
                }
                Ok(())
            }
        }
    }

    fn act(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Start(peer) if self.now.is_none() => {
                let mut id = CallId::default();
                getrandom::fill(&mut id).context("a new call id")?;
                self.begin(id, Phase::Calling, peer);
                // It rings there once the microphone is open.
                self.open()?;
            }
            Action::Start(_) => {}
            Action::Answer => {
                let Some(now) = &mut self.now else { return Ok(()) };
                if now.phase == Phase::Ringing && !now.accepted {
                    now.accepted = true;
                    self.open()?;
                }
            }
            Action::HangUp => {
                let ringing = self.now.as_ref().is_some_and(|now| now.phase == Phase::Ringing);
                self.end(None, Some(if ringing { "declined" } else { "hung up" }));
                self.ended = None;
            }
            Action::Mute(on) => {
                let Some(now) = &mut self.now else { return Ok(()) };
                now.muted = on;
                if let Some(voice) = &now.voice {
                    voice.mute(on);
                }
                self.tell_mic();
            }
            Action::Numbers(on) => self.wants_numbers = on,
        }
        Ok(())
    }

    /// Opens the microphone and the speaker on a thread, because that takes a while, and the
    /// system may ask the person first.
    fn open(&mut self) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        if now.opening || now.voice.is_some() {
            return Ok(());
        }
        now.opening = true;
        let (devices, real, turn) = ((self.options.devices)(), self.options.real, now.turn);
        let (inputs, frames) = (self.inputs.clone(), self.inputs.clone());
        std::thread::Builder::new().name("open the microphone".into()).spawn(move || {
            let voice = if real && !permission::microphone() {
                Err(anyhow::anyhow!("the system does not allow it"))
            } else {
                Voice::open(
                    devices,
                    Box::new(move |opus| {
                        if let Some(inputs) = frames.upgrade() {
                            inputs.send(Input::Frame(turn, opus)).ok();
                        }
                    }),
                )
            };
            if let Some(inputs) = inputs.upgrade() {
                inputs.send(Input::Opened(turn, voice)).ok();
            }
        })?;
        Ok(())
    }

    async fn opened(&mut self, turn: u64, voice: Result<Voice>) -> Result<()> {
        let Some(now) = self.now.as_mut().filter(|now| now.turn == turn) else { return Ok(()) };
        now.opening = false;
        let voice = match voice {
            Ok(voice) => voice,
            Err(error) => {
                log::warn!("microphone: {error:#}");
                self.end(Some("no microphone"), Some("no microphone"));
                return Ok(());
            }
        };
        voice.mute(now.muted);
        now.voice = Some(voice);
        if now.accepted {
            self.connect(true)?;
            self.offer().await
        } else if let Some(sdp) = now.offer.take() {
            self.offered(sdp).await
        } else {
            now.since = Instant::now();
            (self.say)(Say::Ring { peer: now.peer, call: now.id });
            Ok(())
        }
    }

    fn rung(&mut self, id: CallId, peer: Peer) {
        let Some(now) = &mut self.now else { return self.begin(id, Phase::Ringing, peer) };
        if now.id == id {
            return;
        }
        if now.phase != Phase::Calling || now.peer != peer {
            let signal = CallSignal::End("busy".into());
            return (self.say)(Say::Signal { call: id, signal });
        }
        // Both called at once. The smaller id wins, and whoever has the other one answers.
        if id < now.id {
            now.id = id;
            now.phase = Phase::Ringing;
            now.accepted = true;
            now.since = Instant::now();
            if let Some(voice) = now.voice.take() {
                // It is open already, so the call goes on as if it opened now.
                let turn = now.turn;
                if let Some(inputs) = self.inputs.upgrade() {
                    inputs.send(Input::Opened(turn, Ok(voice))).ok();
                }
            }
        }
    }

    fn connect(&mut self, offers: bool) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let time = Instant::now();
        now.phase = Phase::Connecting;
        now.offers = offers;
        (now.heard, now.tried, now.no_direct) = (time, time, Some(time));
        let mut config = RtcConfiguration::default();
        config.ice_servers = vec![IceServer {
            urls: self.options.stun.clone(),
            username: String::new(),
            password: String::new(),
        }];
        if self.options.stun.is_empty() {
            config.ice_servers.clear();
        }
        no_ffmpeg::leave_out();
        let factory = self.factory.get_or_insert_with(PeerConnectionFactory::default);
        let pc = factory.create_peer_connection(config).context("make the connection")?;
        let tell = {
            let (inputs, turn) = (self.inputs.clone(), now.turn);
            move |event| {
                if let Some(inputs) = inputs.upgrade() {
                    inputs.send(Input::Rtc(turn, event)).ok();
                }
            }
        };
        let say = tell.clone();
        pc.on_ice_candidate(Some(Box::new(move |it| {
            say(Rtc::Candidate(json!({
                "candidate": it.candidate(),
                "sdpMid": it.sdp_mid(),
                "sdpMLineIndex": it.sdp_mline_index(),
            })));
        })));
        let say = tell.clone();
        pc.on_connection_state_change(Some(Box::new(move |_| say(Rtc::State))));
        pc.on_track(Some(Box::new(move |event| tell(Rtc::Track(event.track)))));
        let voice = now.voice.as_ref().context("a connection without a voice")?;
        let track = factory.create_audio_track("voice", voice.source());
        pc.add_track(track.into(), &["loft"]).context("add the voice")?;
        now.pc = Some(pc);
        if now.muted || now.paused {
            self.tell_mic();
        }
        Ok(())
    }

    /// A browser shows pictures only if the line goes both ways, so this side adds a track too. It
    /// carries nothing yet.
    fn add_video(&mut self) -> Result<()> {
        let Some(now) = self.now.as_mut().filter(|now| now.video.is_none()) else { return Ok(()) };
        let (Some(pc), Some(factory)) = (&now.pc, &self.factory) else { return Ok(()) };
        // Another kind of source sends black pictures until the first real one.
        let source = NativeVideoSource::new_encoded(VideoResolution { width: 1280, height: 720 });
        let track = factory.create_video_track("picture", source.clone());
        pc.add_track(track.into(), &["loft"]).context("add the pictures")?;
        // Only a Mac has H.264 and H.265, from the system. Elsewhere libWebRTC still names them, but
        // `no_ffmpeg` took them out, and the other side's pictures would never show.
        if !cfg!(target_os = "macos") {
            let mut codecs = factory.get_rtp_receiver_capabilities(MediaType::Video).codecs;
            codecs.retain(|it| {
                !["video/h264", "video/h265"].contains(&&*it.mime_type.to_lowercase())
            });
            let is_video = |it: &RtpTransceiver| {
                matches!(it.sender().track(), Some(MediaStreamTrack::Video(_)))
            };
            let line =
                pc.transceivers().into_iter().find(is_video).context("no line for pictures")?;
            line.set_codec_preferences(codecs).context("choose the formats")?;
        }
        now.video = Some(source);
        Ok(())
    }

    async fn offer(&mut self) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let Some(pc) = &now.pc else { return Ok(()) };
        now.again = pc.signaling_state() != SignalingState::Stable;
        if now.again {
            return Ok(());
        }
        // The default would refuse to receive.
        let options = OfferOptions {
            offer_to_receive_audio: None,
            offer_to_receive_video: None,
            ..Default::default()
        };
        let offer = pc.create_offer(options).await.context("make an offer")?;
        let sdp = offer.to_string();
        pc.set_local_description(offer).await.context("take my offer")?;
        self.say(CallSignal::Offer(sdp));
        Ok(())
    }

    async fn signal(&mut self, id: CallId, signal: CallSignal) -> Result<()> {
        let Some(now) = self.now.as_mut().filter(|now| now.id == id) else {
            // Such as a side that slept through the end. It must not wait for silence to notice.
            if !matches!(signal, CallSignal::End(_)) {
                let signal = CallSignal::End("lost".into());
                (self.say)(Say::Signal { call: id, signal });
            }
            return Ok(());
        };
        match signal {
            CallSignal::End(reason) => {
                let missed = now.phase == Phase::Ringing
                    && ["hung up", "no answer"].contains(&reason.as_str());
                self.end(Some(if missed { "missed" } else { &reason }), None);
            }
            CallSignal::Mic(on) => now.peer_mic = on,
            CallSignal::Ping(number) => self.say(CallSignal::Pong(number)),
            CallSignal::Pong(number) => {
                if let Some((_, at)) = now.ping.filter(|(asked, _)| *asked == number) {
                    now.relay_trip = Some(at.elapsed().as_secs_f64() * 1000.0);
                }
            }
            CallSignal::Offer(sdp) => self.offered(sdp).await?,
            CallSignal::Answer(sdp) => {
                if now.offers {
                    self.set_remote(SdpType::Answer, &sdp).await?;
                    if self.now.as_ref().is_some_and(|now| now.again) {
                        self.offer().await?;
                    }
                }
            }
            CallSignal::Candidate(json) => match &now.pc {
                Some(pc) if pc.current_remote_description().is_some() => {
                    if !self.options.relay_only {
                        add_candidate(pc, &json).await;
                    }
                }
                _ => now.waiting.push(json),
            },
            CallSignal::Picture(shows) => {
                now.they_show = match shows.as_str() {
                    "camera" => Shows::Camera,
                    "screen" => Shows::Screen,
                    _ => Shows::Nothing,
                };
                now.told = true;
                // An older loft never says this, and would take a second line for another voice.
                if now.offers && now.video.is_none() {
                    self.add_video()?;
                    self.offer().await?;
                }
            }
            CallSignal::Ring => {}
        }
        Ok(())
    }

    async fn offered(&mut self, sdp: String) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        if now.phase == Phase::Calling {
            if now.voice.is_none() {
                now.offer = Some(sdp);
                return Ok(());
            }
            self.connect(false)?;
        }
        let Some(Now { offers: false, pc: Some(pc), .. }) = &self.now else { return Ok(()) };
        let pc = pc.clone();
        self.set_remote(SdpType::Offer, &sdp).await?;
        if sdp.lines().any(|line| line.starts_with("m=video ")) {
            self.add_video()?;
        }
        let answer = pc.create_answer(AnswerOptions::default()).await.context("make an answer")?;
        let sdp = answer.to_string();
        pc.set_local_description(answer).await.context("take my answer")?;
        self.say(CallSignal::Answer(sdp));
        if let Some(now) = self.now.as_mut().filter(|now| !now.told) {
            now.told = true;
            self.say(CallSignal::Picture("none".into()));
        }
        Ok(())
    }

    async fn set_remote(&mut self, kind: SdpType, sdp: &str) -> Result<()> {
        let Some(now) = &mut self.now else { return Ok(()) };
        let Some(pc) = &now.pc else { return Ok(()) };
        // A later description has the addresses inside, and the same rules are for them.
        let fits = |line: &&str| match line.strip_prefix("a=candidate:") {
            Some(it) => !self.options.relay_only && !is_name(it),
            None => true,
        };
        let sdp: String = sdp.lines().filter(fits).flat_map(|line| [line, "\r\n"]).collect();
        let description = SessionDescription::parse(&sdp, kind).context("read a description")?;
        pc.set_remote_description(description).await.context("take a description")?;
        for candidate in std::mem::take(&mut now.waiting) {
            if !self.options.relay_only {
                add_candidate(pc, &candidate).await;
            }
        }
        Ok(())
    }

    fn tell_mic(&self) {
        let Some(now) = &self.now else { return };
        // Before that, the other side does not know this call.
        if now.pc.is_some() {
            self.say(CallSignal::Mic(!now.muted && !now.paused));
        }
    }

    fn frame(&mut self, bytes: &[u8]) {
        let Some(now) = &mut self.now else { return };
        if bytes.len() <= 8 || bytes[..4] != now.id[..4] {
            return;
        }
        if !matches!(now.phase, Phase::Connecting | Phase::Talking) {
            return;
        }
        let word = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if word & DEAF != 0 {
            now.unheard = Some(Instant::now());
        }
        let number = word & !DEAF;
        match now.newest {
            Some(newest) if number <= newest => return,
            Some(newest) => now.relay_missing += u64::from(number - newest - 1),
            None => {}
        }
        now.newest = Some(number);
        now.relay_came += 1;
        (now.relayed, now.heard) = (Some(Instant::now()), Instant::now());
        if let Some(voice) = &now.voice {
            voice.relayed(number, &bytes[8..]);
        }
    }

    async fn tick(&mut self) -> Result<()> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ended.as_ref().is_some_and(|(_, at)| at.elapsed() > SHOW_END) {
            self.ended = None;
        }
        let slept = self.ticked.elapsed().is_ok_and(|it| it > Duration::from_secs(3));
        self.ticked = SystemTime::now();
        if slept {
            // The other side may have ended the call, and it says so if it hears anything.
            self.tell_mic();
        }
        let Some(now) = &mut self.now else { return Ok(()) };
        if matches!(now.phase, Phase::Calling | Phase::Ringing) {
            // The system's question about the microphone has no time limit.
            if now.since.elapsed() > RING && !now.opening {
                let tell = (now.phase == Phase::Calling).then_some("no answer");
                self.end(Some("no answer"), tell);
            }
            return Ok(());
        }
        let Some(pc) = now.pc.clone() else { return Ok(()) };
        if now.voice.as_ref().is_some_and(Voice::is_broken) {
            self.end(Some("no microphone"), Some("hung up"));
            return Ok(());
        }
        let paused = now.voice.as_ref().is_some_and(Voice::is_lost);
        if paused != now.paused {
            now.paused = paused;
            self.tell_mic();
        }
        let Some(now) = &mut self.now else { return Ok(()) };
        if self.ticks.is_multiple_of(3) && connected(now) {
            let packets = sound_in(&pc.get_stats().await?).map_or(0, |it| it.came);
            if packets != now.packets || !now.peer_mic {
                now.arrived = Instant::now();
            }
            now.packets = packets;
            now.deaf = now.arrived.elapsed() > DEAF_AFTER;
        }
        if works(now) {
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
        // Each side decides for its own voice. The other one plays what arrives.
        let wait = if now.phase == Phase::Talking { DIRECT_AGAIN } else { FIRST_DIRECT };
        let hears_relay = recent(now.relayed);
        let gone = now.deaf || now.no_direct.is_some_and(|it| it.elapsed() > wait);
        if let Some(voice) = &now.voice {
            voice.route(hears_relay, (!works(now) && gone) || recent(now.unheard));
        }
        if now.phase == Phase::Connecting && (connected(now) || hears_relay) {
            now.phase = Phase::Talking;
            now.talks = Some(Instant::now());
        }
        if restart {
            pc.restart_ice();
            self.offer().await?;
        }
        if self.wants_numbers && self.ticks.is_multiple_of(10) {
            self.count(&pc).await?;
        }
        Ok(())
    }

    /// As `numbers` in call.js: since the last time.
    async fn count(&mut self, pc: &PeerConnection) -> Result<()> {
        let stats = pc.get_stats().await?;
        let Some(now) = self.now.as_mut().filter(|now| now.phase == Phase::Talking) else {
            return Ok(());
        };
        let share =
            |lost: f64, came: f64| (lost + came > 0.0).then_some(100.0 * lost / (lost + came));
        let before = now.counted;
        if direct(now) {
            let trip = stats.iter().find_map(|it| match it {
                RtcStats::CandidatePair(it)
                    if it.candidate_pair.nominated
                        && it.candidate_pair.state == Some(IceCandidatePairState::Succeeded) =>
                {
                    Some(it.candidate_pair.current_round_trip_time * 1000.0)
                }
                _ => None,
            });
            let seen = sound_in(&stats).unwrap_or_default();
            let played = seen.played.saturating_sub(before.played);
            let waited = 1000.0 * (seen.waited - before.waited) / played as f64;
            now.numbers = Numbers {
                trip,
                lost: share(
                    (seen.lost - before.lost).max(0) as f64,
                    seen.came.saturating_sub(before.came) as f64,
                ),
                delay: trip.filter(|_| played > 0).map(|trip| trip / 2.0 + waited),
                picture: None,
            };
            now.counted = seen;
            let time = Instant::now();
            let picture = picture_in(&stats).filter(|_| now.they_show != Shows::Nothing);
            if let (Some(seen), Some((at, before))) = (picture, now.counted_video) {
                let seconds = time.duration_since(at).as_secs_f64();
                let shown = seen.stream.played.saturating_sub(before.stream.played);
                let waited = 1000.0 * (seen.stream.waited - before.stream.waited) / shown as f64;
                now.numbers.picture = Some(PictureNumbers {
                    size: seen.size,
                    frames: seen.frames.saturating_sub(before.frames) as f64 / seconds,
                    rate: seen.bytes.saturating_sub(before.bytes) as f64 * 8.0 / seconds,
                    lost: share(
                        (seen.stream.lost - before.stream.lost).max(0) as f64,
                        seen.stream.came.saturating_sub(before.stream.came) as f64,
                    ),
                    delay: trip.filter(|_| shown > 0).map(|trip| trip / 2.0 + waited),
                });
            }
            now.counted_video = picture.map(|seen| (time, seen));
        } else {
            let (came, missing) = (now.relay_came, now.relay_missing as i64);
            let buffered = now.voice.as_ref().map(|it| f64::from(it.buffered_ms()));
            now.numbers = Numbers {
                trip: now.relay_trip,
                lost: share(
                    (missing - before.lost).max(0) as f64,
                    came.saturating_sub(before.came) as f64,
                ),
                delay: now.relay_trip.zip(buffered).map(|(trip, waits)| trip / 2.0 + waits),
                picture: None,
            };
            now.counted = Counted { came, lost: missing, ..before };
            // The answer comes over the same relay. An older loft gives none.
            let number = now.ping.map_or(1, |(number, _)| number.wrapping_add(1));
            now.ping = Some((number, Instant::now()));
            self.say(CallSignal::Ping(number));
        }
        Ok(())
    }

    fn publish(&mut self) {
        let ringing = |now: &Now| now.phase == Phase::Ringing && !now.accepted;
        if !self.options.real || !self.now.as_ref().is_some_and(ringing) {
            self.bell = None;
        } else if self.bell.is_none() {
            self.bell = Some(Bell::ring());
        }
        let state = match (&self.now, &self.ended) {
            (Some(now), _) => Some(state(now, self.wants_numbers)),
            (None, Some((state, _))) => Some(state.clone()),
            (None, None) => None,
        };
        if state != self.shown {
            self.shown = state.clone();
            (self.show)(state);
        }
    }
}

fn state(now: &Now, numbers: bool) -> State {
    let talking = now.phase == Phase::Talking;
    State {
        peer: now.peer,
        // Whoever said yes waits for the connection, not for a second yes.
        phase: if now.accepted && now.phase == Phase::Ringing {
            Phase::Connecting
        } else {
            now.phase.clone()
        },
        direct: talking.then(|| direct(now)),
        muted: now.muted,
        paused: now.paused,
        they_are_muted: !now.peer_mic,
        they_show: if talking { now.they_show } else { Shows::Nothing },
        seconds: now.talks.map_or(0, |since| since.elapsed().as_secs() as u32),
        numbers: (numbers && talking).then_some(now.numbers),
    }
}

/// A page that may not use the microphone hides its address behind a name. To look one up can make a
/// Mac ask about the local network, and this side's own addresses are enough.
fn is_name(candidate: &str) -> bool {
    candidate.split(' ').nth(4).is_some_and(|address| address.ends_with(".local"))
}

async fn add_candidate(pc: &PeerConnection, json: &str) {
    let candidate: Value = serde_json::from_str(json).unwrap_or_default();
    let line = candidate["candidate"].as_str().unwrap_or_default();
    if line.is_empty() || is_name(line) {
        return;
    }
    let mid = candidate["sdpMid"].as_str().unwrap_or_default();
    let index = candidate["sdpMLineIndex"].as_i64().unwrap_or_default() as i32;
    // One of a kind that this side does not know is no reason to stop.
    let result = match IceCandidate::parse(mid, index, line) {
        Ok(candidate) => pc.add_ice_candidate(candidate).await.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = result {
        log::warn!("candidate: {error}");
    }
}

fn connected(now: &Now) -> bool {
    now.pc.as_ref().is_some_and(|pc| pc.connection_state() == PeerConnectionState::Connected)
}

fn works(now: &Now) -> bool {
    connected(now) && !now.deaf
}

fn direct(now: &Now) -> bool {
    works(now) && !recent(now.relayed)
}

fn recent(time: Option<Instant>) -> bool {
    time.is_some_and(|time| time.elapsed() < RELAY_HEARD)
}

fn sound_in(stats: &[RtcStats]) -> Option<Counted> {
    inbound(stats, "audio").map(counted)
}

fn picture_in(stats: &[RtcStats]) -> Option<Seen> {
    inbound(stats, "video").map(|it| Seen {
        stream: counted(it),
        size: (it.inbound.frame_width, it.inbound.frame_height),
        frames: it.inbound.frames_decoded.into(),
        bytes: it.inbound.bytes_received,
    })
}

fn inbound<'a>(stats: &'a [RtcStats], kind: &str) -> Option<&'a InboundRtpStats> {
    stats.iter().find_map(|it| match it {
        RtcStats::InboundRtp(it) if it.stream.kind == kind => Some(it),
        _ => None,
    })
}

fn counted(it: &InboundRtpStats) -> Counted {
    Counted {
        came: it.received.packets_received,
        lost: it.received.packets_lost,
        waited: it.inbound.jitter_buffer_delay,
        played: it.inbound.jitter_buffer_emitted_count,
    }
}

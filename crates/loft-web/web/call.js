// A call with one person. The sound goes over WebRTC if the two browsers reach each other,
// and as Opus frames over `sendFrame` while they do not.
//
//   const call = createCall({ send, sendFrame, onState, iceServers });
//   call.start(peer)  call.answer()  call.mute(on)  call.hangUp()     // the first two inside a tap
//   call.camera(on)  call.flip()  call.screen(on)                // inside a tap; only on a direct path
//   call.numbers()                                               // how good the connection is
//   call.signal(message)  call.frame(bytes)                       // what the peer sent
//
// `peer` is any name for the other person. The message `ring` carries it, in both directions.
//
// `send` must deliver each message once and in order, over a channel that proves who the peer
// is: the fingerprint in the SDP is what makes the WebRTC sound private. `sendFrame` may lose.
//
// onState gets { phase, peer, path, muted, micPaused, peerMic, reason }:
//   phase    idle, calling, ringing, connecting, talking
//   path     direct, relay, or null before there is sound
//   muted    by the person
//   micPaused  by the system, such as a phone call on an iPhone
//   peerMic  whether the peer sends its voice
//   seconds  how long there has been sound
//   speaker  false on the earpiece of a phone, null where there is no choice
//   canVideo  whether this side can show a picture now: both know how, and the path is direct
//   camera, screen  what this side shows, at most one of them
//   front    whether the camera looks at the person
//   theirs   what the peer shows: none, camera or screen
//   reason   why the last call ended, if not by this person: hung up, missed, declined, busy,
//            no answer, lost, no microphone, failed, and what `send` answers with

import { createRelayAudio, relayAudioWorks } from './relay-audio.js';

const LIMITS = {
  ring: 45_000,
  // From the answer to the use of the relay. Most direct paths are there in a second.
  firstDirect: 1_500,
  // During a call, once the browser says that the path is gone. That takes it about 5 seconds.
  directAgain: 300,
  // So the page counts the packets itself. This long without one means the same.
  deaf: 1_000,
  retryDirect: 10_000,
  lost: 20_000,
};
// How a shared screen goes out. In full size a sharp screen gave 8 pictures a second at 2.5 Mbit/s,
// and 1 at 1 Mbit/s. With this many pixels and a codec made for screens it was 30, and 20 to 30.
// At the limit of its rate each picture waits for the one before: 60 a second came 55 ms late with
// 5 Mbit/s. A slow connection or computer lowers all this by itself.
const SCREEN = {
  smooth: { pixels: 1920 * 1080, rate: 12_000_000, frames: 60 },
  sharp: { pixels: 2560 * 1600, rate: 12_000_000, frames: 30 },
};
const SCREEN_CODECS = ['video/av1', 'video/vp9'];
const TICK = 100;
// The highest bit of a frame number: the sender hears nothing on the direct path.
const DEAF = 0x8000_0000 | 0;

export function createCall({ send, sendFrame, onState = () => {}, onTrouble = () => {}, iceServers = [], relayOnly = false, limits = {}, microphone = openMicrophone }) {
  const limit = { ...LIMITS, ...limits };
  let now = null; // the call that is going on
  let reason = null;
  let last = null;
  let sharp = false;
  let sink = '';
  let earpiece = null; // of this phone
  let shown = '';

  function publish() {
    const state = {
      phase: now?.phase ?? 'idle',
      peer: now?.peer ?? last,
      path: now?.phase === 'talking' ? path(now) : null,
      muted: now?.muted ?? false,
      micPaused: now?.micPaused ?? false,
      peerMic: now?.peerMic ?? true,
      seconds: now?.talks ? Math.floor((Date.now() - now.talks) / 1000) : 0,
      speaker: now?.mic && earpiece ? sink === '' : null,
      canVideo: now?.phase === 'talking' && ready(now) && path(now) === 'direct',
      camera: now?.picture === 'camera',
      screen: now?.picture === 'screen',
      front: now?.front ?? true,
      theirs: now?.theirs ?? 'none',
      turn: now?.turn ?? 0, // so a new picture is always news
      reason,
    };
    const text = JSON.stringify(state);
    if (text === shown) return;
    shown = text;
    onState(state);
  }

  function begin(id, phase, peer) {
    reason = null;
    now = {
      id, phase, peer, muted: false, micPaused: false, peerMic: true, mic: null, stream: null, pc: null, relay: null,
      offers: false, waiting: [], since: Date.now(), heard: 0, relayed: 0, unheard: 0, noDirect: 0, tried: 0, ticked: Date.now(),
      picture: 'none', source: null, theirs: 'none', theirVideo: null, video: null, front: true, turn: 0, told: false,
      frames: 0, ticks: 0, packets: 0, arrived: 0, deaf: false,
      // They exist from the start, so a tap can choose their output before there is sound.
      direct: new Audio(), fallback: new Audio(), headset: null, chose: false,
    };
    now.timer = setInterval(tick, TICK, now);
    return now;
  }

  function end(why, tell = why) {
    if (!now) return;
    const call = now;
    now = null;
    sink = '';
    last = call.peer;
    reason = why;
    if (tell) send({ kind: 'end', call: call.id, reason: tell });
    clearInterval(call.timer);
    call.pc?.close();
    call.relay?.close();
    for (const stream of [call.stream, call.source]) stream?.getTracks().forEach((track) => track.stop());
    for (const player of [call.direct, call.fallback]) player.pause();
    call.lock?.then((lock) => lock?.release());
    document.removeEventListener('visibilitychange', wake);
    document.removeEventListener('touchend', tapped, true);
    if (navigator.audioSession) navigator.audioSession.type = 'auto';
    publish();
  }

  /** Must run inside the tap, because the browser asks for permission here. */
  function openMic(call) {
    // Otherwise the silent switch of an iPhone can silence the call.
    if (navigator.audioSession) navigator.audioSession.type = 'play-and-record';
    keepAwake();
    document.addEventListener('visibilitychange', wake);
    document.addEventListener('touchend', tapped, true);
    call.mic = microphone().then((stream) => record(call, stream));
    return call.mic.then(() => now === call, (error) => {
      console.warn('microphone:', error);
      if (now === call) end('no microphone');
      return false;
    });
  }

  function record(call, stream) {
    const [track] = stream.getAudioTracks();
    if (now !== call) return track.stop();
    call.stream?.getTracks().forEach((old) => old.stop());
    call.stream = stream;
    findEarpiece(call);
    track.enabled = !call.muted;
    const changed = () => {
      const paused = track.muted || track.readyState === 'ended';
      if (call.stream !== stream || paused === call.micPaused) return;
      call.micPaused = paused;
      tellMic(call);
    };
    track.onmute = track.onunmute = track.onended = changed;
    changed();
    // Only after a pause: the voice so far came from the old track.
    call.pc?.getSenders()[0].replaceTrack(track);
    call.relay?.close();
    call.relay = null;
  }

  // An iPhone lists its outputs from iOS 26 on, and only while the microphone is on.
  async function findEarpiece(call) {
    if (!('setSinkId' in Audio.prototype)) return;
    const devices = await navigator.mediaDevices?.enumerateDevices().catch(() => null) ?? [];
    if (now !== call) return;
    earpiece = devices.find((it) => it.kind === 'audiooutput' && /receiver|earpiece/i.test(it.label))?.deviceId;
    // A phone has one microphone of its own. The sound stays in a headset.
    call.headset = devices.filter((it) => it.kind === 'audioinput').length > 1;
    startOnEarpiece(call);
    publish();
  }

  /** Like any phone call. Once there is sound, only the person changes the output. */
  function startOnEarpiece(call) {
    // Not before it is known that there is no headset.
    if (!earpiece || sink || call.headset !== false || call.chose || call.phase === 'talking') return;
    playOn(call, earpiece);
  }

  // Browsers refuse a new output long after a tap, such as after a slow answer to the
  // question about the microphone. Then the next tap tries again.
  function tapped() {
    if (now) startOnEarpiece(now);
  }

  function playOn(call, output) {
    sink = output;
    publish();
    Promise.all([call.direct, call.fallback].map((player) => player.setSinkId(output))).catch((error) => {
      console.warn('output:', error);
      if (now !== call || sink !== output) return;
      sink = '';
      publish();
    });
  }

  // An iPhone that locks itself may take the microphone away.
  function keepAwake() {
    if (now && document.visibilityState === 'visible') now.lock = navigator.wakeLock?.request('screen').catch(() => null);
  }

  /** The page is visible again. WebKit does not always give the microphone back (bug 208516). */
  function wake() {
    keepAwake();
    const call = now;
    if (!call?.stream || document.visibilityState !== 'visible') return;
    setTimeout(() => {
      const [track] = call.stream.getAudioTracks();
      if (now !== call || (!track.muted && track.readyState === 'live')) return;
      microphone().then((stream) => record(call, stream)).catch((error) => console.warn('microphone:', error));
    }, 1000);
  }

  function tellMic(call) {
    if (now !== call) return;
    // Before the ring, the peer does not know this call.
    if (call.pc) send({ kind: 'mic', call: call.id, on: !call.muted && !call.micPaused });
    publish();
  }

  // The picture. An older loft knows nothing of it, and would play it in place of the voice. So
  // whoever made the call first says what it shows. Then the other side offers a line for both
  // pictures, once, and after that they come and go without a new offer.
  const ready = (call) => call.video?.currentDirection === 'sendrecv';

  function tellPicture(call) {
    if (now !== call) return;
    // The system can take the camera away for a while.
    const paused = call.picture === 'camera' && call.source?.getVideoTracks()[0].muted;
    if (call.told) send({ kind: 'picture', call: call.id, shows: paused ? 'none' : call.picture });
    publish();
  }

  function stopPicture(call) {
    call.source?.getTracks().forEach((track) => { track.onended = track.onmute = track.onunmute = null; track.stop(); });
    call.source = null;
    call.picture = 'none';
    call.turn += 1;
  }

  function hide(call) {
    stopPicture(call);
    call.video?.sender.replaceTrack(null).catch(() => {});
    tellPicture(call);
  }

  async function show(kind, front = true) {
    const call = now;
    if (!call || !ready(call)) return;
    // A phone opens only one camera at a time.
    if (kind === 'camera' && call.source) stopPicture(call);
    const turn = ++call.turn;
    let stream;
    try {
      stream = await (kind === 'camera' ? openCamera(front) : openScreen());
    } catch (error) {
      console.warn(`${kind}:`, error);
      if (now !== call || turn !== call.turn) return;
      if (kind === 'camera') hide(call);
      // Closing the list of screens is an answer, not trouble.
      if (kind === 'camera') onTrouble('loft cannot use the camera. Check that it is allowed and that no other app has it.');
      else if (error.name !== 'NotAllowedError' || /system/i.test(error.message)) onTrouble('loft cannot share the screen. Check that this browser may record the screen.');
      return;
    }
    if (now !== call || turn !== call.turn) return stream.getTracks().forEach((track) => track.stop());
    stopPicture(call);
    const [track] = stream.getVideoTracks();
    call.source = stream;
    call.picture = kind;
    call.front = front;
    track.contentHint = kind === 'screen' ? 'detail' : 'motion';
    track.onended = () => { if (call.source === stream && now === call) hide(call); };
    if (kind === 'camera') track.onmute = track.onunmute = () => tellPicture(call);
    try {
      await call.video.sender.replaceTrack(track);
      call.shrunk = null;
      await tune(call);
    } catch (error) {
      console.warn('picture:', error);
      if (now === call && call.source === stream) { hide(call); onTrouble('The picture did not work.'); }
      return;
    }
    if (call.source === stream) tellPicture(call);
  }

  /** Size, codec and bit rate of what goes out. Again when a shared window changes its size. */
  async function tune(call) {
    const [track] = call.source?.getVideoTracks() ?? [];
    if (!track) return;
    const screen = call.picture === 'screen', wanted = SCREEN[sharp ? 'sharp' : 'smooth'];
    const { width = 0, height = 0 } = track.getSettings();
    const shrink = screen ? Math.max(1, Math.sqrt(width * height / wanted.pixels)) : 1;
    const key = `${call.picture} ${shrink.toFixed(2)} ${sharp}`;
    if (call.shrunk === key) return;
    call.shrunk = key;
    const set = async (withCodec) => {
      const { sender } = call.video, how = sender.getParameters();
      const codec = screen && SCREEN_CODECS.map((name) => how.codecs?.find((it) => it.mimeType.toLowerCase() === name)).find(Boolean);
      for (const it of how.encodings ?? []) {
        Object.assign(it, { maxBitrate: screen ? wanted.rate : 4_000_000, maxFramerate: screen ? wanted.frames : 60, scaleResolutionDownBy: shrink });
        if (codec && withCodec) it.codec = codec; else delete it.codec;
      }
      await sender.setParameters(how);
    };
    // An older browser cannot choose the codec for a while.
    await set(true).catch(() => set(false)).catch((error) => console.warn('picture:', error));
  }

  function connect(call, offers) {
    call.phase = 'connecting';
    call.offers = offers;
    call.since = call.heard = call.noDirect = call.tried = Date.now();
    // Without a TURN server, 'relay' means that WebRTC never finds a path.
    const pc = call.pc = new RTCPeerConnection({ iceServers, iceTransportPolicy: relayOnly ? 'relay' : 'all' });
    pc.addTrack(call.stream.getAudioTracks()[0], call.stream);
    pc.onicecandidate = ({ candidate }) => {
      if (candidate && now === call) send({ kind: 'candidate', call: call.id, candidate: candidate.toJSON() });
    };
    pc.ontrack = ({ track }) => {
      const stream = new MediaStream([track]);
      if (track.kind === 'audio') return play(call.direct, stream);
      call.theirVideo = stream;
      publish();
    };
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'connected') { call.arrived = Date.now(); call.deaf = false; } else call.noDirect ||= Date.now();
      tick(call);
    };
    // Only the one who answered makes offers, so two offers never cross.
    if (offers) pc.onnegotiationneeded = () => describe(call, 'offer').catch(failed(call));
    if (call.muted || call.micPaused) tellMic(call);
    publish();
  }

  async function describe(call, kind) {
    await call.pc.setLocalDescription();
    if (now === call) send({ kind, call: call.id, sdp: call.pc.localDescription.sdp });
  }

  const failed = (call) => (error) => {
    console.error('call:', error);
    if (now === call) end('failed');
  };

  function play(player, stream) {
    player.srcObject = stream;
    player.play().catch((error) => console.warn('sound:', error));
  }

  const connected = (call) => call.pc?.connectionState === 'connected';
  const hearsRelay = (call) => Date.now() - call.relayed < 300;
  const works = (call) => connected(call) && !call.deaf;
  const path = (call) => (works(call) && !hearsRelay(call) ? 'direct' : 'relay');

  // A path mostly dies in both directions, so who hears nothing assumes that nobody hears him.
  // If only one direction died, the relay frames of the deaf side say so (`DEAF`).
  async function count(call) {
    if (!connected(call)) return;
    const packets = [...(await call.pc.getStats()).values()].find((it) => it.type === 'inbound-rtp' && it.kind === 'audio')?.packetsReceived;
    const time = Date.now();
    if (packets !== call.packets || !call.peerMic) call.arrived = time;
    call.packets = packets;
    call.deaf = time - call.arrived > limit.deaf;
  }

  function tick(call) {
    if (now !== call) return;
    if (++call.ticks % 3 === 0) count(call);
    if (call.picture === 'screen' && call.ticks % 20 === 0) tune(call);
    const time = Date.now();
    // The page was asleep. The peer may have ended the call, and it says so if it is asked.
    if (time - call.ticked > 3_000) {
      tellMic(call);
      tellPicture(call);
    }
    call.ticked = time;

    if (call.phase === 'calling' || call.phase === 'ringing') {
      if (time - call.since > limit.ring) end('no answer', call.phase === 'calling' ? 'no answer' : null);
      return;
    }
    if (works(call)) call.heard = time;
    if (connected(call)) {
      call.noDirect = 0;
    } else {
      call.noDirect ||= time;
      if (call.offers && time - Math.max(call.tried, call.noDirect) > limit.retryDirect) {
        call.tried = time;
        call.pc.restartIce();
      }
    }
    if (time - call.heard > limit.lost) return end('lost');

    // Each side decides for its own voice. The other one plays what arrives.
    const wait = call.phase === 'talking' ? limit.directAgain : limit.firstDirect;
    if (works(call)) call.relay?.send(false);
    else if (call.deaf || time - call.noDirect > wait) relay(call)?.send(true);
    if (time - call.unheard < 300) relay(call)?.send(true);
    // While a path dies, the same words can arrive on both.
    call.direct.muted = hearsRelay(call);
    if (call.phase === 'connecting' && (connected(call) || hearsRelay(call))) {
      call.phase = 'talking';
      call.talks = Date.now();
    }
    publish();
  }

  function relay(call) {
    if (!call.relay && call.stream && relayAudioWorks()) {
      const tag = new Uint8Array(8);
      tag.set(tagOf(call.id));
      call.relay = createRelayAudio(call.stream, (opus) => {
        const bytes = new Uint8Array(8 + opus.length);
        bytes.set(tag);
        new DataView(bytes.buffer).setUint32(4, (call.frames++ | (works(call) ? 0 : DEAF)) >>> 0);
        bytes.set(opus, 8);
        sendFrame?.(bytes);
      });
      const { ready } = call.relay;
      ready.then((stream) => {
        if (now !== call || !stream) return;
        play(call.fallback, stream);
      }, failed(call));
    }
    return call.relay;
  }

  async function handle(message) {
    if (message.kind === 'ring') return rung(message.call, message.peer);
    const call = now;
    if (!call || call.id !== message.call) {
      // Such as a peer that slept through the end. It must not wait for silence to notice.
      if (message.kind !== 'end') send({ kind: 'end', call: message.call, reason: 'lost' });
      return;
    }
    switch (message.kind) {
      case 'end': {
        const missed = call.phase === 'ringing' && ['hung up', 'no answer'].includes(message.reason);
        return end(missed ? 'missed' : message.reason, null);
      }
      case 'mic': call.peerMic = message.on; return publish();
      case 'ping': return send({ kind: 'pong', call: call.id, number: message.number });
      case 'pong':
        if (message.number === call.ping?.number) call.relayTrip = Math.round(performance.now() - call.ping.at);
        return;
      case 'picture':
        call.theirs = ['camera', 'screen'].includes(message.shows) ? message.shows : 'none';
        call.told = true;
        if (call.offers) call.video ??= call.pc.addTransceiver('video', { direction: 'sendrecv' });
        return publish();
      case 'offer':
        if (call.phase === 'calling') {
          await call.mic;
          if (now !== call) return;
          connect(call, false);
        }
        if (!call.pc || call.offers) return;
        await describeRemote(call, 'offer', message.sdp);
        call.video = call.pc.getTransceivers().find((it) => it.receiver.track.kind === 'video') ?? null;
        if (call.video) call.video.direction = 'sendrecv';
        await describe(call, 'answer');
        if (call.told) return publish();
        call.told = true;
        return tellPicture(call);
      case 'answer':
        return call.offers ? describeRemote(call, 'answer', message.sdp) : undefined;
      case 'candidate':
        if (!call.pc?.remoteDescription) return void call.waiting.push(message.candidate);
        // A candidate of a path type that this browser does not know is no reason to stop.
        return call.pc.addIceCandidate(message.candidate).catch((error) => console.warn('candidate:', error));
    }
  }

  async function describeRemote(call, type, sdp) {
    await call.pc.setRemoteDescription({ type, sdp });
    for (const candidate of call.waiting.splice(0)) await call.pc.addIceCandidate(candidate).catch(() => {});
  }

  function rung(id, peer) {
    if (!now) {
      begin(id, 'ringing', peer);
      return publish();
    }
    if (now.id === id) return;
    if (now.phase !== 'calling' || now.peer !== peer) return send({ kind: 'end', call: id, reason: 'busy' });
    // Both called at once. The smaller id wins, and whoever has the other one answers.
    if (id < now.id) {
      now.id = id;
      now.phase = 'ringing';
      accept(now);
    }
  }

  async function accept(call) {
    const ready = await call.mic.then(() => now === call, () => false);
    if (ready) connect(call, true);
  }

  let queue = Promise.resolve();
  return {
    async start(peer) {
      if (now) return;
      const call = begin(crypto.randomUUID().replaceAll('-', ''), 'calling', peer);
      publish();
      // The id changes if the peer called at the same time.
      const { id } = call;
      if (await openMic(call) && call.id === id) {
        call.since = Date.now();
        send({ kind: 'ring', call: id, peer });
      }
    },
    async answer() {
      const call = now;
      if (call?.phase !== 'ringing' || call.mic) return;
      openMic(call);
      accept(call);
    },
    hangUp() { end(null, now?.phase === 'ringing' ? 'declined' : 'hung up'); },
    mute(on) {
      if (!now) return;
      now.muted = on;
      now.stream?.getAudioTracks().forEach((track) => { track.enabled = !on; });
      tellMic(now);
    },
    /** The speaker or the earpiece of a phone. Inside a tap. Does nothing where there is no choice. */
    speaker(on) {
      if (!now || !earpiece) return;
      now.chose = true;
      playOn(now, on ? '' : earpiece);
    },
    camera(on) {
      if (!now) return;
      // Nobody looks at a phone that is at the ear.
      if (on && ready(now) && earpiece && sink === earpiece && !now.chose) playOn(now, '');
      if (on) show('camera'); else hide(now);
    },
    flip() { if (now?.picture === 'camera') show('camera', !now.front); },
    screen(on) {
      if (!now) return;
      if (on) show('screen'); else hide(now);
    },
    /** Since the last time it was asked. Everything that is not known is missing. */
    async numbers() {
      const call = now;
      if (call?.phase !== 'talking') return null;
      const direct = path(call) === 'direct';
      const stats = [...(await call.pc.getStats()).values()];
      if (now !== call) return null;
      const time = performance.now(), before = call.counted ?? {}, seen = call.counted = { time };
      // How much a counter grew. The first look at one says nothing.
      const grew = (name, value) => {
        if (value === undefined) return undefined;
        seen[name] = value;
        return before[name] === undefined ? undefined : Math.max(0, value - before[name]);
      };
      const second = (time - (before.time ?? time)) / 1000;
      const each = (value) => (value === undefined || !second ? undefined : value / second);
      const share = (lost, came) => (lost === undefined || !(lost + came) ? undefined : 100 * lost / (lost + came));
      const of = (type, kind) => stats.find((it) => it.type === type && it.kind === kind) ?? {};
      if (!direct) {
        // The answer comes over the same relay. An older loft gives none.
        call.ping = { number: (call.ping?.number ?? 0) + 1, at: time };
        send({ kind: 'ping', call: call.id, number: call.ping.number });
        const { received, missing, target } = call.relay?.stats() ?? {};
        const trip = call.relayTrip;
        return { path: 'relay', trip, lost: share(grew('missing', missing), grew('received', received)), delay: trip === undefined || target === undefined ? undefined : trip / 2 + target };
      }
      const pair = stats.find((it) => it.type === 'candidate-pair' && it.nominated && it.state === 'succeeded');
      const trip = pair?.currentRoundTripTime === undefined ? undefined : 1000 * pair.currentRoundTripTime;
      // From leaving that device to being heard or seen here.
      const delay = (name, it) => {
        const [waited, count] = [grew(`${name} waited`, it.jitterBufferDelay), grew(`${name} count`, it.jitterBufferEmittedCount)];
        return trip === undefined || !count ? undefined : trip / 2 + 1000 * waited / count;
      };
      const loss = (name, it) => share(grew(`${name} lost`, it.packetsLost), grew(`${name} came`, it.packetsReceived));
      const sound = of('inbound-rtp', 'audio'), seeing = of('inbound-rtp', 'video'), showing = of('outbound-rtp', 'video');
      const picture = (name, it, frames, bytes) => ({
        width: it.frameWidth, height: it.frameHeight, frames: each(grew(`${name} frames`, frames)), rate: each(grew(`${name} bytes`, bytes)) * 8,
      });
      const numbers = { path: 'direct', trip, lost: loss('sound', sound), delay: delay('sound', sound) };
      if (call.theirs !== 'none' && seeing.framesDecoded !== undefined) {
        numbers.seeing = { ...picture('seeing', seeing, seeing.framesDecoded, seeing.bytesReceived), lost: loss('seeing', seeing), delay: delay('seeing', seeing) };
      }
      if (call.picture !== 'none' && showing.framesEncoded !== undefined) {
        numbers.showing = { ...picture('showing', showing, showing.framesEncoded, showing.bytesSent), limit: showing.qualityLimitationReason };
      }
      return numbers;
    },
    /** Whether a shared screen is sharp rather than smooth. Also while it is shared. */
    sharp(on) {
      sharp = on;
      if (now?.picture === 'screen') tune(now);
    },
    pictures() { return { mine: now?.source ?? null, theirs: now?.theirVideo ?? null }; },
    signal(message) {
      queue = queue.then(() => handle(message)).catch((error) => failed(now)(error));
    },
    frame(bytes) {
      const call = now;
      if (!call || bytes.length <= 8 || tagOf(call.id).some((byte, i) => byte !== bytes[i])) return;
      if (call.phase !== 'connecting' && call.phase !== 'talking') return;
      const word = new DataView(bytes.buffer, bytes.byteOffset).getUint32(4);
      if (word & DEAF) call.unheard = Date.now();
      const number = word & ~DEAF;
      if (!relay(call)?.receive(number, bytes.subarray(8))) return;
      call.relayed = call.heard = Date.now();
    },
    /** What the person hears now, for a level meter. */
    heard() { return (now && hearsRelay(now) ? now.fallback : now?.direct)?.srcObject ?? null; },
    async inspect() {
      const report = await now?.pc?.getStats();
      const stats = report ? [...report.values()] : [];
      const pair = stats.find((it) => it.type === 'candidate-pair' && it.nominated && it.state === 'succeeded');
      const inbound = stats.find((it) => it.type === 'inbound-rtp' && it.kind === 'audio');
      const picture = stats.find((it) => it.type === 'inbound-rtp' && it.kind === 'video');
      return {
        connection: now?.pc?.connectionState,
        pair: pair && { local: report.get(pair.localCandidateId)?.candidateType, remote: report.get(pair.remoteCandidateId)?.candidateType, roundTrip: Math.round(pair.currentRoundTripTime * 1000) },
        packets: inbound && { received: inbound.packetsReceived, lost: inbound.packetsLost },
        picture: picture && { frames: picture.framesDecoded, width: picture.frameWidth, height: picture.frameHeight },
        relay: now?.relay?.stats(),
      };
    },
  };
}

function openMicrophone() {
  if (!navigator.mediaDevices) return Promise.reject(new Error('needs https'));
  return navigator.mediaDevices.getUserMedia({
    audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 },
  });
}

function openCamera(front) {
  // More would empty the battery of a phone.
  const most = matchMedia('(pointer: coarse)').matches ? 30 : 60;
  return navigator.mediaDevices.getUserMedia({
    video: { facingMode: front ? 'user' : 'environment', width: { ideal: 1280 }, height: { ideal: 720 }, frameRate: { ideal: most, max: most } },
  });
}

function openScreen() {
  return navigator.mediaDevices.getDisplayMedia({ video: { frameRate: { ideal: 60, max: 60 } }, audio: false });
}

/** Enough of the call id to drop frames of an earlier call. */
function tagOf(id) {
  return Uint8Array.from({ length: 4 }, (_, i) => parseInt(id.slice(i * 2, i * 2 + 2), 16));
}

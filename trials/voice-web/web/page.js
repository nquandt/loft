// The test page. Its server only passes messages on: in loft, the iroh connection does that.
import { createCall } from './call.js';

const $ = (id) => document.getElementById(id);
const query = new URLSearchParams(location.search);
const room = query.get('room');
const me = crypto.randomUUID();
const started = Date.now();
const log = (text) => { $('log').textContent = `${((Date.now() - started) / 1000).toFixed(1)} ${text}\n${$('log').textContent}`.slice(0, 8000); };
const address = (path) => `${path}?room=${encodeURIComponent(room)}&me=${me}`;

const post = (body) => fetch(address('send'), { method: 'POST', body: JSON.stringify(body), keepalive: true });
let order = Promise.resolve();
// One after the other, because the call needs them in order. The last one has no time to wait.
const send = (message) => {
  if (message.kind === 'end') return void post({ message }).catch(() => {});
  order = order.then(() => post({ message })).catch((error) => log(`not sent: ${error.message}`));
};

let pipe = null;
let pipeAddress = null;
let peer = false;
let state = { phase: 'idle' };
let call = null;

function newCall() {
  call = createCall({
    send,
    sendFrame: (bytes) => pipe?.send(bytes),
    iceServers: settings.stun.map((urls) => ({ urls })),
    relayOnly: $('relayOnly').checked,
    limits: settings.limits,
    microphone: globalThis.testMicrophone,
    onState(next) {
      log(`${next.phase}${next.path ? `, ${next.path}` : ''}${next.muted ? ', muted' : ''}${next.micPaused ? ', microphone paused by the system' : ''}${next.peerMic ? '' : ', the other microphone is off'}${next.reason ? `, ended: ${next.reason}` : ''}`);
      state = next;
      show();
      if (next.phase === 'talking') listOutputs();
    },
  });
}

function show() {
  const { phase, path, muted, peerMic, reason, micPaused } = state;
  const idle = phase === 'idle';
  $('status').textContent = {
    idle: !peer ? 'Waiting for the other device. Open the same link there.' : reason ? `Call ended: ${reason}.` : 'Ready. Tap Call on one device.',
    calling: 'Calling… Tap Answer on the other device.',
    ringing: 'The other device calls you.',
    connecting: 'Connecting…',
    talking: micPaused ? 'Your microphone is paused by the system.' : peerMic ? 'Talking' : 'Talking. The other microphone is off.',
  }[phase];
  $('main').textContent = idle ? 'Call' : phase === 'ringing' ? 'Answer' : 'Hang up';
  $('main').className = idle || phase === 'ringing' ? '' : 'end';
  $('main').disabled = idle && !peer;
  $('mute').disabled = idle || phase === 'ringing';
  $('mute').textContent = muted ? 'Unmute' : 'Mute';
  $('path').textContent = { direct: 'Direct', relay: 'Through a relay' }[path] ?? 'no sound yet';
  $('path').className = path ?? '';
  $('relayOnly').disabled = !idle;
}

$('main').onclick = () => {
  if (state.phase === 'idle') call.start();
  else if (state.phase === 'ringing') call.answer();
  else call.hangUp();
};
$('mute').onclick = () => call.mute(!state.muted);
$('relayOnly').onchange = () => { if (state.phase === 'idle') newCall(); };
$('output').onchange = () => call.output($('output').value).then(() => log(`plays on ${$('output').selectedOptions[0].text}`), (error) => log(`output: ${error.message}`));

async function listOutputs() {
  const devices = (await navigator.mediaDevices.enumerateDevices()).filter((it) => it.kind === 'audiooutput');
  const chosen = $('output').value;
  $('output').replaceChildren(new Option('System default', ''), ...devices.map((it) => new Option(it.label || 'Unnamed', it.deviceId)));
  $('output').value = chosen;
}

// The level of what the person hears.
let meter = null;
let metered = null;
setInterval(() => {
  const stream = call?.heard();
  if (stream !== metered) {
    metered = stream;
    meter?.source.disconnect();
    if (stream) {
      const context = meter?.context ?? new AudioContext();
      const analyser = context.createAnalyser();
      const source = context.createMediaStreamSource(stream);
      source.connect(analyser);
      context.resume();
      meter = { context, source, analyser, samples: new Float32Array(analyser.fftSize) };
    }
  }
  let level = 0;
  if (stream && meter) {
    meter.analyser.getFloatTimeDomainData(meter.samples);
    level = Math.sqrt(meter.samples.reduce((sum, it) => sum + it * it, 0) / meter.samples.length);
  }
  $('level').value = level;
}, 50);
setInterval(async () => {
  if (state.phase !== 'talking') { $('numbers').textContent = ''; return; }
  const { pair, packets, relay } = await call.inspect();
  $('numbers').textContent = state.path === 'direct'
    ? `${pair?.roundTrip ?? '?'} ms round trip, ${packets?.lost ?? '?'} lost`
    : `${Math.round(pipe?.round_trip() ?? 0)} ms round trip, ${relay?.buffered ?? '?'} ms held back, ${relay?.gaps ?? '?'} gaps`;
}, 1000);

for (const type of ['visibilitychange', 'pageshow', 'online', 'offline']) {
  (type === 'visibilitychange' ? document : window).addEventListener(type, () => log(`${type}: ${document.visibilityState}`));
}
addEventListener('pagehide', (event) => {
  if (event.persisted) return;
  call?.hangUp();
  navigator.sendBeacon(address('leave'));
});

async function openPipe() {
  const { default: init, Pipe } = await import('./pkg/pipe.js');
  await init();
  pipe = await Pipe.open(settings.relays, (bytes) => call.frame(bytes));
  pipeAddress = { id: pipe.id(), relay: pipe.relay() };
  log(`relay ${pipeAddress.relay}`);
  if (peer) post({ pipe: pipeAddress });
}

async function receive(event) {
  if ('peer' in event) {
    peer = event.peer;
    log(peer ? 'the other device is here' : 'the other device is gone');
    if (peer && pipeAddress) post({ pipe: pipeAddress });
    show();
  } else if (event.pipe) {
    // One of the two dials.
    if (pipe && event.from < me) pipe.dial(event.pipe.id, event.pipe.relay).then(() => log('relay connection is up'), (error) => log(`relay: ${error.message}`));
    else if (!pipe) waitingPipe = event;
  } else if (event.message) call.signal(event.message);
}
let waitingPipe = null;

const settings = await fetch(address('settings')).then((r) => (r.ok ? r.json() : null));
if (!settings) $('status').textContent = 'This link is not valid. Use the one that the server printed.';
else {
  $('relayOnly').checked = query.has('relay');
  newCall();
  if (!isSecureContext) log('no https: the browser gives no microphone here');
  openPipe().then(() => { if (waitingPipe) receive(waitingPipe); }, (error) => log(`no relay: ${error.message ?? error}`));
  globalThis.trial = { call, state: () => state, level: () => $('level').value, pipe: () => pipe, get now() { return call; } };
  show();
  for (;;) {
    try {
      const answer = await fetch(address('next'));
      if (answer.status === 409) { $('status').textContent = 'Two devices are here already.'; break; }
      if (!answer.ok) throw new Error(answer.status);
      for (const event of await answer.json()) await receive(event);
    } catch {
      await new Promise((done) => setTimeout(done, 1000));
    }
  }
}

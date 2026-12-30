// Starts the web app, and does for it what only a page can do. The app finds the object `loft`
// (src/host.rs) and adds its own functions to it: openLink, scanned, wake, askSafe, back, fileChosen, those for calls and, for tests, state.
import { createCall } from './call.js';
import { createPictures } from './video.js';
import { createFiles } from './files.js';
import { keepUpdated } from './update.js';

const VERSION = '__VERSION__';

// A phone has no console, so the page says it when loft stops.
let ready = false;
function stopped(error) {
  const detail = String(error?.stack ?? error).slice(0, 2000);
  document.getElementById('splash')?.remove();
  if (document.getElementById('stopped')) return;
  const box = document.createElement('div');
  box.id = 'stopped';
  box.setAttribute('role', 'alert');
  box.append(ready ? 'loft had a problem and may have stopped.' : 'loft could not start.');
  const again = document.createElement('button');
  again.textContent = 'Open it again';
  again.onclick = () => location.reload();
  const pre = document.createElement('pre');
  pre.textContent = detail;
  box.append(document.createElement('br'), again, pre);
  document.body.append(box);
}
addEventListener('error', (event) => stopped(event.error ?? event.message));
addEventListener('unhandledrejection', (event) => {
  // Such as a clipboard that the browser refused. loft goes on.
  if (ready && !(event.reason instanceof WebAssembly.RuntimeError)) return console.warn('refused:', event.reason);
  stopped(event.reason);
});

const matches = (rule) => matchMedia(rule).matches;
const agent = navigator.userAgent;
const apple = /iPhone|iPad|iPod/.test(agent) || (/Macintosh/.test(agent) && navigator.maxTouchPoints > 1);
const installed = navigator.standalone === true || matches('(display-mode: standalone)');
// An iPhone home-screen app fills the screen (index.html), but the root still says that it is one
// status bar shorter. GPUI would leave that much empty at the bottom.
if (apple && installed) {
  const root = document.documentElement;
  const { get } = Object.getOwnPropertyDescriptor(Element.prototype, 'clientHeight');
  Object.defineProperty(root, 'clientHeight', { get: () => Math.max(get.call(root), document.body.offsetHeight) });
}
const query = new URLSearchParams(location.search);
const demo = query.get('demo');
const local = ['localhost', '127.0.0.1'].includes(location.hostname);
const deviceLabel = [
  [/iPhone/, 'iPhone'], [/iPad/, 'iPad'], [/Android/, 'Android phone'], [/Windows/, 'PC, in a browser'],
  [/Macintosh/, apple ? 'iPad' : 'Mac, in a browser'], [/CrOS/, 'Chromebook'], [/Linux/, 'Linux, in a browser'],
].find(([rule]) => rule.test(agent))?.[1] ?? 'Browser';

// An invite or attic link is a secret, so it leaves the address bar and the history at once.
function takeLink() {
  if (location.hash.length < 2) return '';
  const link = location.href;
  history.replaceState(null, '', location.pathname + location.search);
  return link;
}
let link = takeLink();

// Only one tab may be loft: two would write to the same store.
const tabs = new BroadcastChannel('loft');
const hold = () => new Promise(() => {}); // until the page goes away
async function first() {
  if (!navigator.locks) return true;
  return new Promise((resolve) => {
    // The wait covers a page that is just reloading and still holds the lock.
    navigator.locks.request('loft', { signal: AbortSignal.timeout(500) }, () => { resolve(true); return hold(); })
      .catch(() => resolve(false));
  });
}

const pushWorks = 'serviceWorker' in navigator && 'PushManager' in window && 'Notification' in window;
function notifications() {
  if (!pushWorks) return 'none';
  if (Notification.permission === 'denied') return 'blocked';
  return Notification.permission === 'granted' && localStorage.getItem('push') ? 'on' : 'off';
}
const from64 = (text) => Uint8Array.from(atob(text.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));
// Each subscription gets its own key pair. The attic needs the private key to send to it.
async function newSubscription() {
  const { pushManager } = await navigator.serviceWorker.ready;
  await (await pushManager.getSubscription())?.unsubscribe();
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']);
  const applicationServerKey = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  const subscription = await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey });
  localStorage.setItem('push', '1');
  return {
    endpoint: subscription.endpoint,
    p256dh: new Uint8Array(subscription.getKey('p256dh')),
    auth: new Uint8Array(subscription.getKey('auth')),
    vapidPrivate: from64((await crypto.subtle.exportKey('jwk', pair.privateKey)).d),
  };
}

// Above everything, because the app itself may be busy or broken.
function tellUpdate(reload) {
  document.getElementById('update')?.remove();
  if (!reload) return;
  const button = document.createElement('button');
  button.id = 'update';
  button.textContent = 'New version of loft. Tap to update';
  button.onclick = reload;
  document.body.append(button);
}

let shown = '', safe = false;

// Voice calls. The app passes on the signals and draws the buttons.
let calling = { phase: 'idle' };
// Why a call was not direct: the kinds of path that each side offered, without the addresses.
// host: its own network, srflx: seen from the internet. An x means that it cannot be known.
let paths = null;
function note(side, { kind, candidate }) {
  if (kind === 'ring') paths = { mine: new Set(), theirs: new Set(), used: new Set() };
  const [, , protocol, , address, , , type] = candidate?.candidate?.split(' ') ?? [];
  if (type) paths?.[side].add(`${type}${address.endsWith('.local') ? 'x' : address.includes(':') ? 6 : 4}${protocol.toLowerCase() === 'tcp' ? 't' : ''}`);
}
const pathReport = () => paths && Object.entries(paths).map(([name, kinds]) => `${name} ${[...kinds].join(' ') || 'none'}`).join(', ');
const canShareScreen = !!navigator.mediaDevices?.getDisplayMedia && !matches('(pointer: coarse)');
// The choice stays on this device.
function showNumbers(on) {
  if (on) localStorage.setItem('numbers', '1'); else localStorage.removeItem('numbers');
  pictures.numbers(on);
  queueMicrotask(tellChoices);
}
const choices = () => ({ numbers: !!localStorage.getItem('numbers'), sharp: !!localStorage.getItem('sharp') });
function tellChoices() { loft.callChoices?.(choices()); }
const pictures = createPictures({
  touch: matches('(pointer: coarse)'),
  canShareScreen,
  act(name, on) { if (name === 'numbers') showNumbers(on); else call[name](on); },
  measure: () => call.numbers(),
  numbersOn: !!localStorage.getItem('numbers'),
});
const call = createCall({
  send(message) {
    note('mine', message);
    loft.sendCall?.(message);
  },
  sendFrame: (bytes) => loft.sendVoice?.(bytes),
  // It tells a device its public address, and sees nothing of the call.
  iceServers: [{ urls: 'stun:stun.cloudflare.com:3478' }],
  relayOnly: local && query.has('relayOnly'),
  microphone: local ? globalThis.testMicrophone : undefined,
  onTrouble: pictures.trouble,
  onState(state) {
    calling = state;
    pictures.show(state, call.pictures());
    if (state.path) paths?.used.add(state.path);
    ringing(state.phase === 'ringing');
    // Later, because a tap in the app may be the cause, and the app is busy with it.
    queueMicrotask(() => loft.callState?.(state.phase === 'idle' && !state.reason ? null : state));
    if (state.phase === 'idle' && state.reason) setTimeout(() => { if (calling === state) loft.callState?.(null); }, 6000);
  },
});
call.sharp(choices().sharp);
if (local) {
  globalThis.testCall = call;
  globalThis.testPaths = pathReport;
  Object.defineProperty(globalThis, 'testCallState', { get: () => calling });
}

let bell;
function ringing(on) {
  if (on === !!bell) return;
  if (!on) {
    clearInterval(bell.timer);
    bell.context.close();
    bell = null;
    return;
  }
  // Respects the silent switch, and does not stop the person's music.
  if (navigator.audioSession) navigator.audioSession.type = 'ambient';
  const context = new AudioContext();
  const ring = () => {
    navigator.vibrate?.([300, 200, 300]);
    for (const [after, pitch] of [[0, 660], [0.22, 880]]) {
      const [tone, volume] = [new OscillatorNode(context, { frequency: pitch }), new GainNode(context, { gain: 0 })];
      const start = context.currentTime + after;
      volume.gain.setValueAtTime(0.0001, start);
      volume.gain.exponentialRampToValueAtTime(0.25, start + 0.03);
      volume.gain.exponentialRampToValueAtTime(0.0001, start + 0.6);
      tone.connect(volume).connect(context.destination);
      tone.start(start);
      tone.stop(start + 0.7);
    }
  };
  context.resume().catch(() => {});
  ring();
  bell = { context, timer: setInterval(ring, 2500) };
}
// A page in the background can still say that someone calls.
async function announce(name) {
  if (document.visibilityState === 'visible' || !pushWorks || Notification.permission !== 'granted') return;
  const registration = await navigator.serviceWorker.ready;
  registration.showNotification(name || 'loft', { body: 'Calls you', icon: '/icon-192.png', tag: 'call' }).catch(() => {});
}
addEventListener('pagehide', (event) => { if (!event.persisted) call.hangUp(); });
const files = createFiles({
  // The app may be busy, such as with the tap that chose the file.
  attach: (file) => setTimeout(() => loft.fileChosen?.(file)),
  touch: matches('(pointer: coarse)'),
});
globalThis.loft = {
  demo: demo === '1' ? 'welcome' : demo,
  relay: local ? query.get('relay') : null,
  tested: local,
  touch: matches('(pointer: coarse)'),
  // iOS blurs a strip under its status bar. Only Safari knows this property.
  blurredTop: installed && CSS.supports('-webkit-touch-callout', 'none'),
  homeScreenFirst: apple && !installed,
  clipboard: isSecureContext && !!navigator.clipboard,
  canShare: !!navigator.share,
  deviceLabel,
  version: VERSION,
  // The heights that an iPhone reports wrongly at times: screen, window, page, and its safe areas.
  sizes() {
    const probe = document.createElement('div');
    probe.style.cssText = 'position:fixed;visibility:hidden;padding:env(safe-area-inset-top) 0 env(safe-area-inset-bottom)';
    document.body.append(probe);
    const { paddingTop, paddingBottom } = getComputedStyle(probe);
    const canvas = document.querySelector('canvas')?.getBoundingClientRect().height;
    probe.remove();
    return [screen.height, innerHeight, document.documentElement.clientHeight, canvas, parseInt(paddingTop), parseInt(paddingBottom)].join(' ')
      + (paths ? `. Last call: ${pathReport()}` : '');
  },
  notifications: notifications(),
  // Runs inside a tap: browsers ask for permission only then.
  async subscribe() {
    const answer = await Notification.requestPermission();
    return answer === 'granted' ? newSubscription() : answer === 'denied' ? 'blocked' : 'off';
  },
  async settle() {
    navigator.storage?.persist?.().catch(() => {});
    if (notifications() !== 'on') return null;
    const { pushManager } = await navigator.serviceWorker.ready;
    return await pushManager.getSubscription() ? null : newSubscription();
  },
  // The camera over the app. What it reads goes to the app.
  scan() {
    import('./camera.js').then(({ scan }) => scan())
      .then((text) => { if (text) loft.scanned(text); })
      .catch((error) => console.warn('could not scan:', error));
  },
  share(url) { navigator.share({ url }).catch(() => {}); },
  setState(text) { shown = text; },
  canCall: 'RTCPeerConnection' in window && !!navigator.mediaDevices,
  // These run inside a tap: browsers give the microphone only then.
  startCall(conversation) { call.start(conversation); },
  answerCall() { call.answer(); },
  hangUp() { call.hangUp(); },
  mute(text) { call.mute(text === 'yes'); },
  speaker(text) { call.speaker(text === 'yes'); },
  canShareScreen,
  // Later, because the app asks and is busy with it.
  tellChoices() { queueMicrotask(tellChoices); },
  sharp(text) {
    if (text === 'yes') localStorage.setItem('sharp', '1'); else localStorage.removeItem('sharp');
    call.sharp(text === 'yes');
    queueMicrotask(tellChoices);
  },
  showNumbers(text) { showNumbers(text === 'yes'); },
  camera(text) { call.camera(text === 'yes'); },
  screen(text) { call.screen(text === 'yes'); },
  callEvent(message) {
    if (message.kind === 'ring') announce(message.name);
    note('theirs', message);
    call.signal(message);
  },
  hearVoice(bytes) { call.frame(bytes); },
  pickFiles() { files.pick(); },
  readFile: (part) => files.read(part),
  forgetFile(id) { files.forget(id); },
  holdFile: (about) => files.hold(about),
  addToFile(part) { files.add(part); },
  drawFile: (about) => files.picture(about),
  saveFile: (id) => files.save(id),
  dropFile(id) { files.drop(id); },
  setSafe(text) { safe = text === 'yes'; },
  readState() { this.state?.(); return shown; },
  ready() {
    ready = true;
    document.getElementById('splash')?.remove();
    performance.mark('ready');
    // The app is still drawing its frame now.
    if (link) setTimeout((it) => this.openLink(it), 0, link);
    link = '';
  },
};

// Home-screen apps have no swipe from the left edge to go back, so this is one.
let swipe = null;
addEventListener('touchstart', ({ touches }) => {
  const [{ clientX: x, clientY: y }] = touches;
  swipe = touches.length === 1 && x < 28 ? { x, y } : null;
}, { capture: true, passive: true });
addEventListener('touchend', ({ changedTouches: [{ clientX, clientY }] }) => {
  const [right, down] = swipe ? [clientX - swipe.x, Math.abs(clientY - swipe.y)] : [0, 0];
  swipe = null;
  if (right > 60 && right > 2 * down) loft.back?.('');
}, { capture: true, passive: true });
addEventListener('touchcancel', () => { swipe = null; }, { capture: true, passive: true });

// A phone has a camera. A computer may have none, and then there is no button for it.
async function hasCamera() {
  if (!navigator.mediaDevices?.getUserMedia) return false;
  if (matches('(pointer: coarse)')) return true;
  const devices = await navigator.mediaDevices.enumerateDevices().catch(() => []);
  return devices.some(({ kind }) => kind === 'videoinput');
}

async function start() {
  let registered = Promise.resolve();
  if ('serviceWorker' in navigator) {
    // Loading a new version must not depend on it, so a failure is only written down.
    registered = navigator.serviceWorker.register('sw.js', { updateViaCache: 'none' })
      .catch((error) => console.warn('no service worker:', error));
    navigator.serviceWorker.addEventListener('message', ({ data }) => { if (data === 'wake') loft.wake?.(''); });
  }
  keepUpdated({
    build: VERSION,
    registered,
    // Before the app runs there is nothing to lose. It says no while there is a draft or a secret.
    safe() { safe = !ready; loft.askSafe?.(''); return safe && calling.phase === 'idle'; },
    tell: tellUpdate,
  });
  const mine = demo !== null || await first();
  loft.elsewhere = !mine;
  if (mine) {
    // Links that open in a second tab belong here.
    tabs.onmessage = ({ data }) => { if (typeof data === 'string') { if (ready) loft.openLink(data); else link = data; } };
    addEventListener('hashchange', () => { const next = takeLink(); if (next && ready) loft.openLink(next); });
    const wake = () => { if (document.visibilityState === 'visible') loft.wake?.(''); };
    document.addEventListener('visibilitychange', wake);
    addEventListener('online', wake);
    addEventListener('pageshow', wake);
  } else {
    if (link) tabs.postMessage(link);
    link = '';
    navigator.locks.request('loft', () => { location.reload(); return hold(); });
  }
  loft.canScan = await hasCamera();
  const { default: init } = await import('./loft.js');
  await init({ module_or_path: 'loft_bg.wasm' });
}
start().catch(stopped);

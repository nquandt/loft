// Starts the web app, and does for it what only a page can do. The app finds the object `loft`
// (src/host.rs) and adds its own functions to it: openLink, wake, askSafe and, for tests, state.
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
    return [screen.height, innerHeight, document.documentElement.clientHeight, canvas, parseInt(paddingTop), parseInt(paddingBottom)].join(' ');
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
  share(url) { navigator.share({ url }).catch(() => {}); },
  setState(text) { shown = text; },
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
    safe() { safe = !ready; loft.askSafe?.(''); return safe; },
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
  const { default: init } = await import('./loft.js');
  await init({ module_or_path: 'loft_bg.wasm' });
}
start().catch(stopped);

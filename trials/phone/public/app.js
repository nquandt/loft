import { from64, get, set, to64 } from './store.js';
const enc = new TextEncoder();
const results = {};
const $ = (id) => document.getElementById(id);
const post = async (url, value) => {
  const r = await fetch(url, { method: 'POST', body: JSON.stringify(value) });
  const j = await r.json(); if (!r.ok) throw new Error(j.error); return j;
};
function show(id, ok, text) {
  results[id] = { ok, text };
  const el = $(id + '-result'); el.textContent = (ok === null ? '' : ok ? 'Works. ' : 'Problem. ') + text;
  el.className = ok === null ? '' : ok ? 'good' : 'bad';
  post('/api/report', { agent: navigator.userAgent, installed: installed(), results }).catch(() => {});
}
const run = (id, f) => $(id).addEventListener('click', () => f().catch((e) => show(id, false, `${e.name}: ${e.message}`)));
const installed = () => navigator.standalone === true || matchMedia('(display-mode: standalone)').matches;

run('passkey', async () => {
  const made = await navigator.credentials.create({ publicKey: {
    rp: { name: 'loft test', id: location.hostname },
    user: { id: crypto.getRandomValues(new Uint8Array(16)), name: 'loft test', displayName: 'loft test' },
    challenge: crypto.getRandomValues(new Uint8Array(32)), pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
    authenticatorSelection: { residentKey: 'required', userVerification: 'required' }, extensions: { prf: {} },
  } });
  const r = made.response;
  await set('passkey', { id: made.rawId, publicKey: to64(r.getPublicKey()), synced: (new Uint8Array(r.getAuthenticatorData())[32] & 0x10) !== 0 });
  show('passkey', true, 'Passkey made. Now approve a device.');
});
run('approve', async () => {
  const p = await get('passkey'); if (!p) throw new Error('make the passkey first');
  const message = JSON.stringify({ list: 2, devices: ['mac', 'iphone'] });
  const got = await navigator.credentials.get({ publicKey: {
    challenge: await crypto.subtle.digest('SHA-256', enc.encode(message)), rpId: location.hostname,
    allowCredentials: [{ type: 'public-key', id: p.id }], userVerification: 'required',
    extensions: { prf: { eval: { first: enc.encode('loft trial backup key') } } },
  } });
  const r = got.response;
  const { result } = await post('/api/passkey', { publicKey: p.publicKey, message,
    authenticatorData: to64(r.authenticatorData), clientDataJSON: to64(r.clientDataJSON), signature: to64(r.signature) });
  const prf = !!got.getClientExtensionResults().prf?.results?.first;
  show('approve', result === 'ok', `Signature: ${result}. Backup key from passkey: ${prf ? 'yes' : 'no'}. Synced: ${p.synced ? 'yes' : 'no'}.`);
});
run('push', async () => {
  if (!('PushManager' in window)) throw new Error(installed() ? 'no push here' : 'add this page to the home screen and open it from there');
  if (await Notification.requestPermission() !== 'granted') throw new Error('notifications are not allowed');
  const reg = await navigator.serviceWorker.ready;
  const { key } = await (await fetch('/api/key')).json();
  const subscription = await reg.pushManager.getSubscription() ?? await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: from64(key) });
  let room = await get('roomKey');
  if (!room) { room = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']); await set('roomKey', room); }
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const data = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, room, enc.encode('This was sealed. Your phone opened it while loft was closed.'));
  await set('lastPush', null);
  await post('/api/push', { subscription, delay: 20, sealed: { iv: to64(iv), data: to64(data) } });
  show('push', null, 'Sending in 20 seconds. Close the app and lock the phone now.');
});
run('forget', async () => {
  await (await (await navigator.serviceWorker.ready).pushManager?.getSubscription())?.unsubscribe();
  for (const r of await navigator.serviceWorker.getRegistrations()) await r.unregister();
  for (const k of await caches.keys()) await caches.delete(k);
  indexedDB.deleteDatabase('trial');
  show('forget', true, 'Removed. Delete the passkey "loft test" in the Passwords app.');
});

async function start() {
  if (!('serviceWorker' in navigator)) throw new Error('no service worker');
  await navigator.serviceWorker.register('/sw.js', { type: 'module' });
  show('installed', installed(), installed() ? 'Opened from the home screen.' : 'Tap Share, then Add to Home Screen, and open it from there.');
  const now = { name: 'Ed25519' };
  let device = await get('device');
  const old = !!device;
  if (!device) { device = await crypto.subtle.generateKey(now, false, ['sign', 'verify']); await set('device', device); }
  const m = enc.encode('hello');
  const valid = await crypto.subtle.verify(now, device.publicKey, await crypto.subtle.sign(now, device.privateKey, m), m);
  let hidden = false; try { await crypto.subtle.exportKey('pkcs8', device.privateKey); } catch { hidden = true; }
  const kept = await navigator.storage?.persist?.();
  show('device', valid && hidden, `${old ? 'Still here from last time' : 'New'}. Cannot be copied out: ${hidden ? 'yes' : 'no'}. Storage kept: ${kept ? 'yes' : 'not promised'}.`);
  await pushed();
}
async function pushed() {
  const last = await get('lastPush');
  if (last) show('push', last.result === 'opened' && last.shown === 'yes', `Sealed message: ${last.result}. Notification shown: ${last.shown}. The app was ${last.appWas}.`);
}
document.addEventListener('visibilitychange', () => { if (!document.hidden) pushed(); });
start().catch((e) => show('device', false, `${e.name}: ${e.message}`));

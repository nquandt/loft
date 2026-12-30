// Usage: PW=<folder with node_modules/playwright-core> node check.mjs   (the server must run on ORIGIN)
import { createRequire } from 'node:module';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { verifyPasskey } from './server.mjs';
const { chromium } = createRequire(process.env.PW + '/')('playwright-core');
const ORIGIN = process.env.ORIGIN ?? 'http://localhost:8931';

const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: 390, height: 844 }, permissions: ['notifications'] });
const page = await context.newPage();
const errors = []; page.on('pageerror', (e) => errors.push(String(e)));
const cdp = await context.newCDPSession(page);
await cdp.send('WebAuthn.enable');
await cdp.send('WebAuthn.addVirtualAuthenticator', { options: { protocol: 'ctap2', ctap2Version: 'ctap2_1', transport: 'internal', hasResidentKey: true, hasUserVerification: true, isUserVerified: true, hasPrf: true } });
const text = (id) => page.locator(`#${id}-result`);
const has = (id, re) => page.waitForFunction(([i, r]) => new RegExp(r).test(document.getElementById(i).textContent), [`${id}-result`, re], { timeout: 10000 });

await page.goto(ORIGIN); await has('device', 'copied out: yes');
await page.reload(); await has('device', 'Still here'); console.log('device key survives a reload and cannot be exported');

let sent; page.on('request', (r) => { if (r.url().endsWith('/api/passkey')) sent = r.postDataJSON(); });
await page.click('#passkey'); await has('passkey', 'Works'); await page.click('#approve'); await has('approve', 'Signature: ok');
console.log('passkey:', await text('approve').textContent());
assert.equal(verifyPasskey(sent, ORIGIN), 'ok');
assert.notEqual(verifyPasskey({ ...sent, message: sent.message.replace('iphone', 'thief') }, ORIGIN), 'ok');
assert.notEqual(verifyPasskey(sent, 'https://evil.example'), 'ok');
const other = crypto.generateKeyPairSync('ec', { namedCurve: 'P-256' }).publicKey.export({ format: 'der', type: 'spki' }).toString('base64url');
assert.equal(verifyPasskey({ ...sent, publicKey: other }, ORIGIN), 'bad signature');
console.log('changed list, wrong site and wrong key are all rejected');

const push = await page.evaluate(async () => {
  const s = await import('/store.js');
  const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']); await s.set('roomKey', key);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  return JSON.stringify({ iv: s.to64(iv), data: s.to64(await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, new TextEncoder().encode('sealed hello'))) });
});
let registrationId; cdp.on('ServiceWorker.workerRegistrationUpdated', (e) => { registrationId = e.registrations[0]?.registrationId ?? registrationId; });
await cdp.send('ServiceWorker.enable'); await page.waitForTimeout(500);
await cdp.send('ServiceWorker.deliverPushMessage', { origin: ORIGIN, registrationId, data: push });
assert.ok(registrationId, 'service worker not found');
const lastPush = () => page.evaluate(async () => (await (await import('/store.js')).get('lastPush'))?.result);
for (let i = 0; i < 40 && !(await lastPush()); i += 1) await page.waitForTimeout(250);
assert.equal(await lastPush(), 'opened');
console.log('notification shown:', await page.evaluate(async () => (await (await import('/store.js')).get('lastPush')).shown));
console.log('push opened by the service worker; notification:', await page.evaluate(async () => (await (await navigator.serviceWorker.ready).getNotifications())[0]?.body ?? 'not listed'));

const bad = await page.evaluate(async () => (await fetch('/api/push', { method: 'POST', body: JSON.stringify({ subscription: { endpoint: 'https://127.0.0.1/x' } }) })).status);
assert.equal(bad, 400); console.log('push to any other address is refused');
await context.setOffline(true); await page.reload(); await has('device', 'Still here'); console.log('opens offline');
await context.setOffline(false); await page.reload(); await has('device', 'Still here');
await page.screenshot({ path: process.env.SHOT, fullPage: true });
await page.click('#forget'); await has('forget', 'Removed');
assert.deepEqual(errors, []); await browser.close(); console.log('all passed');

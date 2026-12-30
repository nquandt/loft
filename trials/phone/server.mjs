// Throwaway trial server. Listens on 127.0.0.1 only; a tunnel makes it reachable.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import webpush from 'web-push';

const PORT = Number(process.env.PORT ?? 8931);
const ORIGIN = process.env.ORIGIN ?? `http://localhost:${PORT}`;
const DATA = path.join(import.meta.dirname, '.data');
const PUBLIC = path.join(import.meta.dirname, 'public');
fs.mkdirSync(DATA, { recursive: true, mode: 0o700 });

// In loft each phone makes this key itself and gives it to its attic and contacts.
const keyFile = path.join(DATA, 'vapid.json');
if (!fs.existsSync(keyFile)) fs.writeFileSync(keyFile, JSON.stringify(webpush.generateVAPIDKeys()), { mode: 0o600 });
const vapid = JSON.parse(fs.readFileSync(keyFile, 'utf8'));

// The page is public while the tunnel is up, so only real push services may be called.
const PUSH_HOSTS = /^(web\.push\.apple\.com|fcm\.googleapis\.com|updates\.push\.services\.mozilla\.com)$/;
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.json': 'application/manifest+json', '.png': 'image/png' };
const MAX_WAITING = 5;
let waiting = 0;

const b64 = (s) => Buffer.from(s, 'base64url');
const sha256 = (b) => crypto.createHash('sha256').update(b).digest();

/** Checks a passkey signature the way another member's device would: public key only. */
export function verifyPasskey({ publicKey, authenticatorData, clientDataJSON, signature, message }, origin = ORIGIN) {
  const client = JSON.parse(b64(clientDataJSON));
  const auth = b64(authenticatorData);
  if (client.type !== 'webauthn.get') return 'wrong type';
  if (client.origin !== origin) return 'wrong origin';
  if (client.challenge !== sha256(Buffer.from(message)).toString('base64url')) return 'signature is for another message';
  if (!auth.subarray(0, 32).equals(sha256(Buffer.from(new URL(origin).hostname)))) return 'wrong site';
  if ((auth[32] & 0x04) === 0) return 'person was not verified';
  const key = crypto.createPublicKey({ key: b64(publicKey), format: 'der', type: 'spki' });
  const ok = crypto.verify('sha256', Buffer.concat([auth, sha256(b64(clientDataJSON))]), key, b64(signature));
  return ok ? 'ok' : 'bad signature';
}

async function body(req) {
  let text = '';
  for await (const chunk of req) {
    text += chunk;
    if (text.length > 20_000) throw new Error('too large');
  }
  return JSON.parse(text);
}

const log = (kind, value) =>
  fs.appendFileSync(path.join(DATA, 'results.jsonl'), JSON.stringify({ at: new Date().toISOString(), kind, value }) + '\n');

const api = {
  'POST /api/passkey': async (b) => ({ result: verifyPasskey(b) }),
  'POST /api/report': async (b) => { log('report', b); return { ok: true }; },
  'POST /api/push': async ({ subscription, sealed, delay }) => {
    const url = new URL(subscription.endpoint);
    if (url.protocol !== 'https:' || !PUSH_HOSTS.test(url.hostname)) throw new Error('not a push service');
    if (waiting >= MAX_WAITING) throw new Error('too many waiting');
    waiting += 1;
    setTimeout(async () => {
      try {
        const r = await webpush.sendNotification(subscription, JSON.stringify(sealed), {
          vapidDetails: { subject: ORIGIN, ...vapid }, TTL: 3600, urgency: 'high', timeout: 10_000,
        });
        log('push', { host: url.hostname, status: r.statusCode });
      } catch (e) {
        log('push', { host: url.hostname, error: e.statusCode ?? e.message, body: String(e.body ?? '').slice(0, 300) });
      } finally { waiting -= 1; }
    }, Math.min(Math.max(Number(delay) || 0, 0), 120) * 1000);
    return { ok: true };
  },
};

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, ORIGIN);
  const send = (status, value) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(value)); };
  // LOGIN_WALL=1 imitates Cloudflare Access for check-login.mjs.
  if (process.env.LOGIN_WALL && !/login=ok/.test(req.headers.cookie ?? '')) {
    console.log('no login:', url.pathname, req.headers['sec-fetch-dest'], req.headers['user-agent']);
    res.writeHead(302, { location: 'https://login.invalid/' }); return res.end();
  }
  try {
    if (url.pathname === '/api/key') return send(200, { key: vapid.publicKey });
    const handler = api[`${req.method} ${url.pathname}`];
    if (handler) return send(200, await handler(await body(req)));
    const name = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
    if (req.method !== 'GET' || !fs.readdirSync(PUBLIC).includes(name)) return send(404, { error: 'not found' });
    res.writeHead(200, { 'content-type': TYPES[path.extname(name)], 'cache-control': 'no-cache',
      'content-security-policy': "default-src 'self'; manifest-src 'self' data:; style-src 'self' 'unsafe-inline'", 'x-robots-tag': 'noindex' });
    const file = (n) => fs.readFileSync(path.join(PUBLIC, n));
    if (name === 'sw.js') return res.end(file('store.js').toString().replaceAll('export ', '') + file(name));
    // Safari fetches a manifest without the login cookie, so the page carries it.
    if (name === 'index.html') return res.end(file(name).toString().replace('/manifest.json', `data:application/manifest+json,${encodeURIComponent(file('manifest.json').toString().replaceAll('"/', `"${ORIGIN}/`))}`));
    res.end(file(name));
  } catch (e) { send(400, { error: e.message }); }
});
if (process.argv[1] === import.meta.filename) server.listen(PORT, '127.0.0.1', () => console.log(`${ORIGIN} on 127.0.0.1:${PORT}`));

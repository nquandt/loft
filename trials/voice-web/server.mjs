// Serves the test page and passes messages between two pages. For the trial only: loft has its
// iroh connection for this, and there nobody between the two can change a message.
//
//   node server.mjs            http://127.0.0.1:8932
import { randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join } from 'node:path';

const { HOST = '127.0.0.1', PORT = '8932', STUN = 'stun:stun.cloudflare.com:3478', RELAYS = '', LIMITS = '{}' } = process.env;
// Whoever has the link can call, so it is not a guessable one.
const ROOM = process.env.ROOM ?? randomBytes(9).toString('base64url');
const web = join(import.meta.dirname, 'web');
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const FILES = new Set(['index.html', 'page.js', 'call.js', 'relay-audio.js', 'worklet.js', 'pkg/pipe.js', 'pkg/pipe_bg.wasm']);
const list = (text) => text.split(',').filter(Boolean);
const settings = { stun: list(STUN), relays: list(RELAYS), limits: JSON.parse(LIMITS) };

const members = new Map();
const others = (me) => [...members].filter(([id]) => id !== me).map(([, member]) => member);
function push(member, event) {
  member.events.push(event);
  flush(member);
}
function flush(member) {
  if (!member.waiting || !member.events.length) return;
  member.waiting.end(JSON.stringify(member.events.splice(0)));
  member.waiting = null;
}
function leave(me) {
  if (!members.delete(me)) return;
  for (const other of others(me)) push(other, { peer: false });
}
setInterval(() => {
  for (const [me, member] of members) if (!member.waiting && Date.now() - member.seen > 10_000) leave(me);
}, 1000);

async function body(request) {
  let text = '';
  for await (const part of request) if ((text += part).length > 100_000) throw new Error('too large');
  return JSON.parse(text);
}

async function answer(request, response) {
  const url = new URL(request.url, 'http://trial');
  const path = url.pathname.slice(1) || 'index.html';
  response.setHeader('cache-control', 'no-store');
  if (FILES.has(path)) {
    const file = await readFile(join(web, path));
    return response.setHeader('content-type', TYPES[extname(path)]).end(file);
  }
  const me = url.searchParams.get('me');
  if (url.searchParams.get('room') !== ROOM || !me) return response.writeHead(404).end();
  if (path === 'settings') return response.end(JSON.stringify(settings));
  if (path === 'leave') return response.end(leave(me));
  if (path === 'send') {
    const event = await body(request);
    for (const other of others(me)) push(other, { ...event, from: me });
    return response.end();
  }
  if (path !== 'next') return response.writeHead(404).end();
  // A long poll, because some tunnels hold back an event stream.
  let member = members.get(me);
  if (!member) {
    if (members.size > 1) return response.writeHead(409).end();
    members.set(me, member = { events: [], waiting: null, seen: 0 });
    for (const other of others(me)) { push(other, { peer: true }); push(member, { peer: true }); }
  }
  member.waiting?.end('[]');
  member.waiting = response;
  member.seen = Date.now();
  const timer = setTimeout(() => { if (member.waiting === response) { member.waiting = null; response.end('[]'); } }, 20_000);
  response.on('close', () => {
    clearTimeout(timer);
    member.seen = Date.now();
    if (member.waiting === response) member.waiting = null;
  });
  flush(member);
}

createServer((request, response) => {
  answer(request, response).catch((error) => { if (!response.headersSent) response.writeHead(500); response.end(String(error.message)); });
}).listen(Number(PORT), HOST, function () {
  console.log(`Open this on both devices. Another device needs a tunnel: put its address in place of the first part.\nhttp://${HOST}:${this.address().port}/?room=${ROOM}`);
});

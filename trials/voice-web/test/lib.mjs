// Starts and stops what the tests need. All of it listens on 127.0.0.1 with free ports, except
// WebRTC and `udpGate`, which need the network address of this machine.
import { spawn } from 'node:child_process';
import { createSocket } from 'node:dgram';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { connect, createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const tools = process.env.TOOLS;
if (!tools) throw new Error('set TOOLS, see README.md');
process.env.PLAYWRIGHT_BROWSERS_PATH ??= join(tools, 'pw/browsers');
export const playwright = createRequire(join(tools, 'pw/'))('playwright');

const children = new Set();
const scratch = mkdtempSync(join(tmpdir(), 'voice-trial-'));
process.on('exit', () => {
  for (const child of children) child.kill('SIGKILL');
  rmSync(scratch, { recursive: true, force: true });
});
export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

export async function until(check, ms, what) {
  const from = Date.now();
  for (;;) {
    if (await check()) return Date.now() - from;
    if (Date.now() - from > ms) throw new Error(`not after ${ms} ms: ${what}`);
    await sleep(20);
  }
}

function start(command, args, env = {}) {
  const child = spawn(command, args, { env: { ...process.env, ...env } });
  children.add(child);
  const program = { text: '', child };
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (data) => { program.text += data; });
  return program;
}

const freePort = () => new Promise((done) => {
  const server = createServer().listen(0, '127.0.0.1', () => { const { port } = server.address(); server.close(() => done(port)); });
});

export async function startRelay() {
  const [port, metrics] = [await freePort(), await freePort()];
  const config = join(scratch, `${port}.toml`);
  writeFileSync(config, `http_bind_addr = "127.0.0.1:${port}"\nmetrics_bind_addr = "127.0.0.1:${metrics}"\nenable_quic_addr_discovery = false\n`);
  start(join(tools, 'iroh-relay-v1.7.0/iroh-relay'), ['-c', config]);
  const read = () => fetch(`http://127.0.0.1:${metrics}/metrics`).then((r) => r.text(), () => '');
  await until(read, 10_000, 'relay server starts');
  return {
    port,
    url: `http://127.0.0.1:${port}/`,
    /** Bytes that the relay server itself counted. */
    bytes: async () => Number((await read()).match(/^\S*bytes_sent\S* (\d+)/m)?.[1]),
  };
}

export async function startPage(env) {
  const program = start('node', [join(import.meta.dirname, '../server.mjs')], { PORT: '0', STUN: '', ...env });
  let url;
  await until(() => (url = program.text.match(/http:\S+/)?.[0]), 10_000, 'page server starts');
  return url;
}

/** A TCP proxy that behaves like a slow mobile network: every byte is late, some very late. */
export async function slowNetwork(to, { delay, jitter, stallEvery, stall }) {
  const pump = (from, into) => {
    const waiting = [];
    let timer = null;
    let free = 0;
    const next = () => {
      timer = null;
      while (waiting.length && waiting[0].at <= Date.now()) {
        const { data } = waiting.shift();
        if (!into.destroyed) into.write(data);
      }
      if (waiting.length) timer = setTimeout(next, Math.max(0, waiting[0].at - Date.now()));
    };
    from.on('data', (data) => {
      // TCP keeps the order, so one late packet holds up all that follow.
      free = Math.max(free, Date.now() + delay + Math.random() * jitter + (Math.random() < 1 / stallEvery ? stall : 0));
      waiting.push({ at: free, data });
      timer ??= setTimeout(next, free - Date.now());
    });
    from.on('close', () => into.destroy());
    from.on('error', () => into.destroy());
  };
  const server = createServer({ noDelay: true }, (near) => {
    const far = connect({ port: to, host: '127.0.0.1', noDelay: true });
    pump(near, far);
    pump(far, near);
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  return `http://127.0.0.1:${server.address().port}/`;
}

/** Puts itself into every WebRTC path, so that a test can cut the paths and join them again. */
export function udpGate() {
  const gate = { open: true, packets: 0 };
  const ports = new Map();
  async function portFor(address, port) {
    const key = `${address}:${port}`;
    if (!ports.has(key)) {
      ports.set(key, new Promise((done) => {
        const socket = createSocket('udp4');
        let other = null;
        socket.on('error', () => {});
        socket.on('message', (data, from) => {
          if (!gate.open) return;
          gate.packets++;
          const owner = from.address === address && from.port === Number(port);
          if (!owner) other = from;
          if (owner && other) socket.send(data, other.port, other.address);
          else if (!owner) socket.send(data, Number(port), address);
        });
        socket.bind(0, () => done(socket.address().port));
      }));
    }
    return ports.get(key);
  }
  const PATTERN = /(candidate:\S+ \d+ udp \d+ )(\d+\.\d+\.\d+\.\d+) (\d+)/gi;
  gate.watch = async (page) => {
    await page.exposeFunction('throughGate', async (text) => {
      for (const [all, head, address, port] of [...text.matchAll(PATTERN)]) {
        text = text.replace(all, `${head}${address} ${await portFor(address, port)}`);
      }
      return text;
    });
    await page.addInitScript(() => {
      const send = fetch;
      globalThis.fetch = async (url, init) => send(url, init?.body ? { ...init, body: await throughGate(init.body) } : init);
    });
  };
  return gate;
}

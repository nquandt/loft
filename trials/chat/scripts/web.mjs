// Build the web app into dist/ and serve it on this computer only.
//   node scripts/web.mjs            build, then serve http://127.0.0.1:8790/
//   node scripts/web.mjs build      build only
//   node scripts/web.mjs serve      serve dist/ only
// Set OUT to build or serve another folder than dist/.
// Needs wasm-bindgen (the version in Cargo.lock) and wasm-opt. Set TOOLS to a folder that has
// them if they are not on the PATH.
import { execFileSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, resolve } from 'node:path';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';

const root = resolve(import.meta.dirname, '..');
const dist = resolve(root, process.env.OUT ?? 'dist');
const command = process.argv[2] ?? 'all';
const env = { ...process.env, PATH: `${process.env.TOOLS ?? ''}:${process.env.PATH}` };
const run = (program, ...args) => execFileSync(program, args, { cwd: root, stdio: 'inherit', env });
const kib = (n) => `${(n / 1024).toFixed(0)} KiB`;

if (command !== 'serve') {
  run('cargo', 'build', '--release', '-p', 'chat-web', '--target', 'wasm32-unknown-unknown');
  rmSync(dist, { recursive: true, force: true });
  mkdirSync(dist, { recursive: true });
  run('wasm-bindgen', '--target', 'web', '--no-typescript', '--out-dir', dist, '--out-name', 'chat',
    'target/wasm32-unknown-unknown/release/chat-web.wasm');
  const wasm = join(dist, 'chat_bg.wasm');
  run('wasm-opt', '-Oz', '--enable-bulk-memory', '--enable-nontrapping-float-to-int', '--enable-sign-ext',
    '--enable-reference-types', '--enable-multivalue', '--enable-mutable-globals', wasm, '-o', wasm);
  cpSync(join(root, 'web'), dist, { recursive: true });
  for (const name of readdirSync(dist).filter((n) => /\.(wasm|js|html)$/.test(n))) {
    const data = readFileSync(join(dist, name));
    const br = brotliCompressSync(data, { params: { [constants.BROTLI_PARAM_QUALITY]: 11, [constants.BROTLI_PARAM_SIZE_HINT]: data.length } });
    const gz = gzipSync(data, { level: 9 });
    writeFileSync(join(dist, `${name}.br`), br);
    writeFileSync(join(dist, `${name}.gz`), gz);
    console.log(`${name}: raw ${kib(data.length)}, gzip ${kib(gz.length)}, brotli ${kib(br.length)}`);
  }
}

if (command !== 'build') {
  const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.wasm': 'application/wasm', '.png': 'image/png', '.svg': 'image/svg+xml', '.webmanifest': 'application/manifest+json' };
  const port = Number(process.env.PORT ?? 8790);
  createServer((request, response) => {
    let path;
    try { path = decodeURIComponent(new URL(request.url, 'http://x').pathname); } catch { path = ''; }
    if (path === '/sw.js') {
      // Removes the worker that trials/phone left at the same address.
      response.writeHead(200, { 'content-type': 'text/javascript' }).end("addEventListener('install', () => skipWaiting()); addEventListener('activate', (e) => e.waitUntil(caches.keys().then((k) => Promise.all(k.map((n) => caches.delete(n)))).then(() => registration.unregister())));");
      return;
    }
    const file = resolve(dist, `.${path.endsWith('/') ? `${path}index.html` : path}`);
    if (!file.startsWith(dist) || !statSync(file, { throwIfNoEntry: false })?.isFile()) {
      response.writeHead(404).end('Not found');
      return;
    }
    if (process.env.LOGIN_WALL && !/login=ok/.test(request.headers.cookie ?? '')) {
      console.log('no login:', path); // imitates Cloudflare Access
      response.writeHead(302, { location: 'https://login.invalid/' }).end();
      return;
    }
    if (process.env.ORIGIN && file.endsWith('index.html')) {
      // Safari fetches a manifest without the login cookie, so the page carries it.
      const manifest = JSON.parse(readFileSync(join(dist, 'manifest.webmanifest')));
      const absolute = (url) => new URL(url, `${process.env.ORIGIN}/`).href;
      const start = absolute('/?debug=1');
      const full = { ...manifest, id: start, start_url: start, scope: absolute('/'), icons: manifest.icons.map((i) => ({ ...i, src: absolute(i.src) })) };
      response.writeHead(200, { 'content-type': types['.html'], 'cache-control': 'no-cache', 'x-robots-tag': 'noindex' });
      response.end(readFileSync(file, 'utf8').replace('href="manifest.webmanifest"', `href="data:application/manifest+json,${encodeURIComponent(JSON.stringify(full))}"`));
      return;
    }
    const accepted = request.headers['accept-encoding'] ?? '';
    const packed = [['br', '.br'], ['gzip', '.gz']].find(([name, end]) => accepted.includes(name) && statSync(file + end, { throwIfNoEntry: false }));
    response.writeHead(200, {
      'content-type': types[extname(file)] ?? 'application/octet-stream',
      'cache-control': 'no-cache',
      vary: 'accept-encoding',
      ...(packed && { 'content-encoding': packed[0] }),
    });
    response.end(readFileSync(file + (packed?.[1] ?? '')));
  }).listen(port, '127.0.0.1', () => console.log(`http://127.0.0.1:${port}/  (add ?debug=1 for the overlay)`));
}

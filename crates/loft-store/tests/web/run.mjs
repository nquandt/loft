// Runs the wasm tests in a window and in a service worker, then both at once on one database.
// Needs: PW, a folder with node_modules/playwright; wasm-bindgen and wasm-bindgen-test-runner
// on the PATH, in the version of Cargo.lock.
// PW=... PLAYWRIGHT_BROWSERS_PATH=... node crates/loft-store/tests/web/run.mjs
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';

const playwright = createRequire(path.join(process.env.PW, 'x.js'))('playwright');
const root = process.cwd();
const target = 'wasm32-unknown-unknown';
const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
let failed = false;
const report = (name, ok, detail = '') => {
  failed ||= !ok;
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name} ${detail}`);
};

function build(command, ...what) {
  const args = [command, '--quiet', '-p', 'loft-store', '--target', target, '--message-format', 'json', ...what];
  const out = execFileSync('cargo', args, { cwd: root, maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'inherit'] });
  return out.toString().split('\n').filter((l) => l.startsWith('{')).map((l) => JSON.parse(l))
    .filter((m) => m.reason === 'compiler-artifact' && m.executable).map((m) => m.executable);
}

async function suite(engine, wasm, mode, port) {
  const name = `${engine} ${mode} ${path.basename(wasm)}`;
  const server = spawn('wasm-bindgen-test-runner', [wasm], { cwd: root, stdio: 'ignore', env: {
    ...process.env, NO_HEADLESS: '1', WASM_BINDGEN_TEST_ADDRESS: `127.0.0.1:${port}`, [`WASM_BINDGEN_USE_${mode}`]: '1',
  } });
  const browser = await playwright[engine].launch();
  const page = await (await browser.newContext()).newPage();
  const errors = [];
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('pageerror', (e) => errors.push(String(e)));
  let text = '';
  try {
    for (let i = 0; i < 100; i++) { if (await page.goto(`http://127.0.0.1:${port}/`).catch(() => null)) break; await wait(100); }
    const done = () => page.waitForFunction(() => /test result: .*/.test(document.querySelector('#output')?.textContent), null, { timeout: 60_000 });
    await done().catch(() => {});
    text = await page.locator('#output').textContent();
  } finally { await browser.close(); server.kill(); }
  const ok = /test result: ok\. [1-9]/.test(text);
  report(name, ok, text.match(/test result: .*/)?.[0]);
  if (!ok) console.log(text, errors.join('\n'));
}

const PAGE = `<script type="module">
  import init, { read, write } from './both.js';
  await init(); Object.assign(window, { read, write });
  await navigator.serviceWorker.register('./worker.js', { type: 'module' });
  const worker = (await navigator.serviceWorker.ready).active;
  window.ask = (...m) => new Promise((ok) => { const c = new MessageChannel(); c.port1.onmessage = (e) => ok(e.data); worker.postMessage(m, [c.port2]); });
  window.ready = true;
</script>`;
const WORKER = `import init, { read, write } from './both.js';
  const started = init(), run = { read, write };
  addEventListener('install', (e) => { skipWaiting(); e.waitUntil(started); });
  addEventListener('message', (e) => e.waitUntil(started.then(() => run[e.data[0]](...e.data.slice(1))).then((v) => ({ v }), (e) => ({ e: String(e) })).then((r) => e.ports[0].postMessage(r))));`;

async function together(engine, base) {
  const browser = await playwright[engine].launch();
  try {
    const page = await (await browser.newContext()).newPage();
    await page.goto(base);
    await page.waitForFunction(() => window.ready, null, { timeout: 20_000 });
    const got = await page.evaluate(async () => {
      const [mine, theirs] = await Promise.all([write('both', 'window', 100, 100), ask('write', 'both', 'worker', 100, 100)]);
      return { mine, theirs, window: await read('both'), worker: await ask('read', 'both') };
    });
    const both = got.window.length === 200 && got.worker.v?.length === 200;
    report(`${engine} window and worker at once`, both && got.mine !== got.theirs.v, JSON.stringify({ created: [got.mine, got.theirs], keys: got.window.length }));

    // Values must survive a real reload of the page.
    await page.reload();
    await page.waitForFunction(() => window.ready);
    report(`${engine} after a reload`, (await page.evaluate(() => read('both'))).length === 200);

    if (engine === 'chromium') {
      // A new profile, because Chromium remembers the free space after the first write.
      const page = await (await browser.newContext()).newPage();
      await page.goto(base);
      await page.waitForFunction(() => window.ready);
      const devtools = await page.context().newCDPSession(page);
      await devtools.send('Storage.overrideQuotaForOrigin', { origin: new URL(base).origin, quotaSize: 3_000_000 });
      const small = await page.evaluate(() => write('full', 'small', 3, 100).then(() => 'stored', String));
      const error = await page.evaluate(() => write('full', 'large', 1, 5_000_000).then(() => 'stored', String));
      const rows = await page.evaluate(() => read('full').then((r) => r.length, String));
      report('chromium real quota', small === 'stored' && error === 'Full' && rows === 3, `${small}, ${error}, ${rows} rows left`);
    }
  } finally { await browser.close(); }
}

const tests = build('test', '--no-run', '--lib', '--test', 'it');
const [example] = build('build', '--example', 'two_contexts');
const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'store-web-'));
execFileSync('wasm-bindgen', ['--target', 'web', '--no-typescript', '--out-name', 'both', '--out-dir', folder, example]);
const types = { '.js': 'text/javascript', '.wasm': 'application/wasm' };
const site = http.createServer((request, response) => {
  const name = path.basename(request.url);
  const own = { '': PAGE, 'worker.js': WORKER }[name];
  const file = path.join(folder, name);
  if (own === undefined && !fs.existsSync(file)) return response.writeHead(404).end();
  response.writeHead(200, { 'content-type': types[path.extname(name)] ?? 'text/html' });
  response.end(own ?? fs.readFileSync(file));
});
await new Promise((ok) => site.listen(0, '127.0.0.1', ok));

let port = 8960;
for (const engine of ['chromium', 'webkit']) {
  const runs = tests.flatMap((wasm) => ['BROWSER', 'SERVICE_WORKER'].map((mode) => suite(engine, wasm, mode, port++)));
  await Promise.all([...runs, together(engine, `http://127.0.0.1:${site.address().port}/`)]
    .map((run) => run.catch((error) => report(engine, false, error.stack))));
}
site.close();
fs.rmSync(folder, { recursive: true });
process.exit(failed ? 1 : 0);

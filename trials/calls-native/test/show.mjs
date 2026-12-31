// A real browser sends its camera and its screen, and GPUI draws them offscreen.
//   TOOLS=<folder> node test/show.mjs [chromium|webkit]
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..'), tools = process.env.TOOLS;
process.env.PLAYWRIGHT_BROWSERS_PATH ??= join(tools, 'browsers');
const playwright = createRequire(join(tools, 'pw/'))('playwright');
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const name = process.argv[2] ?? 'chromium', port = process.env.PORT ?? '8996';
const child = spawn(join(root, 'target/release/show'), ['live', '--port', port], { stdio: ['ignore', 'pipe', 'inherit'] });
process.on('exit', () => child.kill());
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(1));
child.on('exit', (code, signal) => { console.log(`stopped: ${code} ${signal}`); process.exit(1); });
await new Promise((done) => child.stdout.on('data', (data) => { process.stdout.write(data); if (/open http/.test(data)) done(); }));
const browser = await playwright[name].launch({ args: name === 'chromium' ? ['--disable-audio-output', '--autoplay-policy=no-user-gesture-required'] : [] });
const page = await browser.newPage();
await page.addInitScript({ path: join(root, 'test/page.js') });
await page.goto(`http://127.0.0.1:${port}/?test`);
await page.evaluate((options) => window.arrange(options), { feed: name === 'webkit' });
await page.evaluate(() => window.page.native('ring'));
await sleep(500);
await page.evaluate(() => void window.page.call.answer());
await sleep(2000);
for (const kind of ['camera', 'screen', 'camera', 'screen']) {
  console.log(`-- ${kind} on`);
  await page.evaluate((kind) => void window.page.call[kind](true), kind);
  await sleep(8000);
  if (kind === 'camera') console.log(JSON.stringify((await page.evaluate(() => window.page.look())).numbers.seeing));
  await page.evaluate((kind) => void window.page.call[kind](false), kind);
  console.log(`-- ${kind} off`);
  await sleep(2500);
}
child.removeAllListeners('exit');
await browser.close();
process.exit(0);

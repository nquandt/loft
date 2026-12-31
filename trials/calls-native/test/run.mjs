// Calls between the native program and real browsers, with test tones and test pictures. No real
// microphone, camera, screen or speaker is opened, and no permission is asked for.
//   TOOLS=<folder> node test/run.mjs [chromium|webkit] [name of a test ...]
import { execFileSync, spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const tools = process.env.TOOLS;
if (!tools) throw new Error('set TOOLS, see README.md');
process.env.PLAYWRIGHT_BROWSERS_PATH ??= join(tools, 'browsers');
const playwright = createRequire(join(tools, 'pw/'))('playwright');
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const median = (values) => [...values].sort((a, b) => a - b)[values.length >> 1];
const high = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length * 0.95)];

const running = new Set();
process.on('exit', () => running.forEach((child) => child.kill('SIGKILL')));
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(1));
const failures = [];
function check(name, passed, detail = '') {
  if (!passed) failures.push(name);
  console.log(`${passed ? 'pass' : 'FAIL'}  ${name}${detail ? `: ${detail}` : ''}`);
}
const info = (name, detail) => console.log(`      ${name}: ${detail}`);

function serve(port, args) {
  const child = spawn(join(root, 'target/release/call'), ['serve', '--port', port, ...args, ...(process.env.ARGS?.split(' ') ?? [])]);
  running.add(child);
  child.stderr.on('data', (data) => console.log(`      native: ${data}`.trimEnd()));
  return new Promise((done, fail) => {
    child.stdout.on('data', (data) => /open http/.test(data) && done(child));
    child.on('exit', (code, signal) => { running.delete(child); console.log(`      native: STOPPED ${code} ${signal}`); fail(new Error('stopped')); });
  });
}
/** Processor seconds and memory in MB of the native program. */
function usage(child) {
  const [memory, time] = execFileSync('ps', ['-o', 'rss=,time=', '-p', child.pid]).toString().trim().split(/\s+/);
  const [minutes, seconds] = time.split(':');
  return { memory: memory / 1024, seconds: 60 * minutes + Number(seconds) };
}

const delays = (sent, heard) => heard.map((time) => time - sent.findLast((it) => it <= time)).filter((it) => it < 900);

async function open(browserName, port, { args = [], query = '' } = {}) {
  const child = await serve(port, args);
  const browser = await playwright[browserName].launch({
    // The first one keeps Chromium away from the real speaker.
    args: browserName === 'chromium' ? ['--disable-audio-output', '--autoplay-policy=no-user-gesture-required'] : [],
  });
  const page = await browser.newPage();
  page.on('pageerror', (error) => console.log(`      page: ${error}`));
  page.on('console', (it) => ['error', 'warning'].includes(it.type()) && console.log(`      page: ${it.text()}`));
  await page.addInitScript({ path: join(root, 'test/page.js') });
  await page.goto(`http://127.0.0.1:${port}/?test${query}`);
  await page.evaluate((options) => window.arrange(options), { feed: browserName === 'webkit' });
  const it = {
    name: browserName, child, page,
    run: (f, arg) => page.evaluate(f, arg),
    native: (what, on) => page.evaluate(([what, on]) => window.page.native(what, on), [what, on]),
    look: () => page.evaluate(() => window.page.look()),
    state: () => page.evaluate(() => window.page.state),
    async until(what, test, ms = 15_000) {
      const start = Date.now();
      while (Date.now() - start < ms) {
        if (await test()) return Date.now() - start;
        await sleep(50);
      }
      throw new Error(`waited in vain: ${what}. Page: ${JSON.stringify(await it.state())}. Native: ${JSON.stringify({ ...(await it.look()), seen: 0, sound: 0, feed: 0 })}`);
    },
    async close() { await browser.close(); child.removeAllListeners('exit'); running.delete(child); child.kill(); },
  };
  return it;
}

/** `caller` is 'page' or 'native'. The other one answers. */
async function connect(it, caller) {
  if (caller === 'page') {
    await it.run(() => void window.page.call.start('the native program'));
    await it.until('the native program rings', async () => (await it.look()).phase === 'ringing');
    await it.native('answer');
  } else {
    await it.native('ring');
    await it.until('the page rings', async () => (await it.state()).phase === 'ringing');
    await it.run(() => void window.page.call.answer());
  }
  const time = await it.until('both talk', async () => (await it.state()).phase === 'talking' && (await it.look()).phase === 'talking');
  await it.run(() => window.page.listen());
  return time;
}

async function sound(it, label, seconds) {
  await sleep(2000);
  const from = Date.now();
  await sleep(seconds * 1000);
  const recent = (times) => times.filter((time) => time > from);
  const there = await it.run(() => ({ sent: window.page.sent, heard: window.page.heard }));
  const here = await it.look();
  const web = it.name === 'webkit' ? here.feed : there;
  const toPage = delays(here.sound.sent, recent(web.heard)), toNative = delays(web.sent, recent(here.sound.heard));
  const extra = it.name === 'webkit' ? ' (with the second connection)' : '';
  check(`${label}: the page hears the native program`, toPage.length >= seconds - 1, `${toPage.length} of ${seconds} bursts, ${median(toPage)?.toFixed(0)} ms${extra}`);
  check(`${label}: the native program hears the page`, toNative.length >= seconds - 1, `${toNative.length} of ${seconds} bursts, ${median(toNative)?.toFixed(0)} ms${extra}`);
  return here;
}
// Functions and streams cannot leave the page.
const heardBy = async (it) => (it.name === 'webkit' ? (await it.look()).feed.heard : it.run(() => [...window.page.heard]));

const tests = {
  async calls(name, port) {
    for (const caller of process.env.CALLER ? [process.env.CALLER] : ['page', 'native']) {
      const label = `${name}, ${caller} calls`;
      const it = await open(name, port);
      try {
        const setup = await connect(it, caller);
        const { path, canVideo } = await it.state();
        await it.until('pictures are possible', async () => (await it.state()).canVideo && (await it.look()).canVideo);
        check(`${label}: connects`, path === 'direct', `${setup} ms after the answer, ${path}, native: ${(await it.look()).directAfterMs} ms; pictures at once: ${canVideo}`);
        info(label, (await it.run(() => window.page.signals.map((s) => `${s[0][0]}:${s[1]}`).join(' '))).replace(/((\w:)candidate ?)+/g, '$2candidates '));
        await sound(it, label, 6);

        // Mute, both ways. Silence must measure as silence.
        await it.native('mute', true);
        await sleep(1500);
        let before = (await heardBy(it)).length;
        await sleep(2500);
        check(`${label}: muted native program is silent`, (await heardBy(it)).length === before && !(await it.state()).peerMic);
        await it.native('mute', false);
        await sleep(2500);
        check(`${label}: and heard again`, (await heardBy(it)).length > before && (await it.state()).peerMic);
        await it.run(() => window.page.call.mute(true));
        await sleep(2200);
        before = (await it.look()).sound;
        await sleep(2500);
        const after = await it.look();
        check(`${label}: muted page is silent`, after.sound.heard.length === before.heard.length && !after.peerMic && after.connected && !after.deaf, `loudest sample ${after.sound.peaks.at(-1)}`);
        await it.run(() => window.page.call.mute(false));

        // A new way: only the one who answered can start it.
        const pair = () => it.run(() => window.page.pc.remoteDescription.sdp.match(/ice-ufrag:(\S+)/)[1]);
        const old = await pair();
        if (caller === 'page') await it.native('restartIce'); else await it.run(() => window.page.pc.restartIce());
        await it.until('new ICE names', async () => (await pair()) !== old);
        await sleep(1000);
        before = [(await heardBy(it)).length, (await it.look()).sound.heard.length];
        await sleep(3000);
        check(`${label}: goes on after an ICE restart`, (await heardBy(it)).length >= before[0] + 2 && (await it.look()).sound.heard.length >= before[1] + 2 && (await it.look()).connected);

        if (caller === 'page') {
          await it.native('hangUp');
          const ms = await it.until('the page ends', async () => (await it.state()).phase === 'idle');
          check(`${label}: native program hangs up`, (await it.state()).reason === 'hung up', `${ms} ms`);
        } else {
          await it.run(() => window.page.call.hangUp());
          const ms = await it.until('the native program ends', async () => (await it.look()).phase === 'idle');
          const look = await it.look();
          await sleep(300);
          check(`${label}: page hangs up`, look.reason === 'hung up' && (await it.look()).sound.steps === look.sound.steps, `${ms} ms`);
        }
        // And once more on the same page.
        await connect(it, caller);
        check(`${label}: a second call connects`, true);
      } catch (error) { check(label, false, error.message); } finally { await it.close(); }
    }
    const it = await open(name, port);
    try {
      await it.native('ring');
      await it.until('the page rings', async () => (await it.state()).phase === 'ringing');
      await it.run(() => window.page.call.hangUp());
      await it.until('it ends', async () => (await it.look()).phase === 'idle');
      check(`${name}: the page declines`, (await it.look()).reason === 'declined');
      await it.run(() => void window.page.call.start('native'));
      await it.until('it rings', async () => (await it.look()).phase === 'ringing');
      await it.native('hangUp');
      await it.until('it ends', async () => (await it.state()).phase === 'idle');
      check(`${name}: the native program declines`, (await it.state()).reason === 'declined');
    } catch (error) { check(`${name}, declining`, false, error.message); } finally { await it.close(); }
  },

  /** Only Chromium: in WebKit the relay plays through the real speaker. */
  async relay(name, port) {
    if (name === 'webkit') return info('webkit, relay', 'not run, it would open the real speaker');
    for (const caller of ['page', 'native']) {
      const it = await open(name, port, { args: ['--no-direct'], query: '&relay' });
      const label = `${name}, relay only, ${caller} calls`;
      try {
        const setup = await connect(it, caller);
        const here = await sound(it, label, 8);
        const state = await it.state();
        check(`${label}: uses the relay`, state.path === 'relay' && here.path === 'relay' && !here.connected && here.relayReceived > 300, `after ${setup} ms, ${here.relayReceived} frames came, ${here.relaySent} went`);
        const { trip } = await it.run(async () => { await window.page.call.numbers(); await new Promise((done) => setTimeout(done, 300)); return window.page.call.numbers(); });
        check(`${label}: ping and pong`, trip !== undefined && trip < 100, `${trip} ms`);
        await it.native('mute', true);
        await sleep(1500);
        const before = (await heardBy(it)).length;
        await sleep(2500);
        check(`${label}: muted native program is silent`, (await heardBy(it)).length === before);
      } catch (error) { check(label, false, error.message); } finally { await it.close(); }
    }
  },

  async pictures(name, port) {
    const codecs = (process.env.CODECS ?? `VP8 VP9 AV1 H264${name === 'webkit' ? ' H265' : ''}`).split(' ');
    const seconds = Number(process.env.LENGTH ?? 12);
    for (const codec of codecs) {
      const it = await open(name, port, { args: ['--codec', codec] });
      try {
        await connect(it, process.env.CALLER ?? 'page');
        await it.until('pictures are possible', async () => (await it.state()).canVideo && (await it.look()).canVideo);
        await sleep(1000);
        const idle = usage(it.child);
        await sleep(5000);
        info(`${name}, voice only`, `${((usage(it.child).seconds - idle.seconds) / 5 * 100).toFixed(1)} % of a core, ${idle.memory.toFixed(0)} MB`);
        await picture(it, `${name}, camera from the native program`, 'camera', 'native', seconds);
        await picture(it, `${name}, screen from the native program`, 'screen', 'native', seconds);
        // The page chooses its codec by itself, so once is enough.
        if (codec !== codecs[0]) continue;
        await picture(it, `${name}, camera from the page`, 'camera', 'page', seconds);
        await picture(it, `${name}, screen from the page`, 'screen', 'page', seconds);
        // call.js prefers AV1. As in a browser that has only VP9.
        await it.run(() => { window.page.noAv1 = true; });
        await picture(it, `${name}, screen from the page without AV1`, 'screen', 'page', seconds);
      } catch (error) { check(`${name}, ${codec}`, false, error.message); } finally { await it.close(); }
    }
  },
};

/** Megabytes, with what the graphics card shares with the program. */
const footprint = (child) => Number(execFileSync('footprint', ['-f', 'bytes', String(child.pid)]).toString().match(/Footprint: (\d+)/)[1]) / 1e6;

/** Not in the usual run. A call with both screens for a while. */
tests.minute = async (name, port) => {
  const it = await open(name, port, { args: ['--codec', process.env.CODEC ?? 'AV1'] });
  try {
    await connect(it, 'page');
    await it.until('pictures are possible', async () => (await it.state()).canVideo && (await it.look()).canVideo);
    await it.native('screen', true);
    await it.run(() => void window.page.call.screen(true));
    await sleep(5000);
    const length = Number(process.env.LENGTH ?? 60);
    const [before, frames, seen] = [usage(it.child), (await it.look()).seen.frames, await it.run(() => window.page.pictures.length)];
    const sizes = [];
    for (let at = 0; at < length; at += 10) { sizes.push(footprint(it.child).toFixed(0)); await sleep(10_000); }
    sizes.push(footprint(it.child).toFixed(0));
    const look = await it.look();
    const share = (usage(it.child).seconds - before.seconds) / length * 100;
    const there = (await it.run(() => window.page.pictures.length)) - seen, here = look.seen.frames - frames;
    check(`${name}, ${length} s with both screens`, there > length * 20 && here > length * 15 && look.connected, `${look.numbers.showing.codec} out, ${there} pictures; ${look.numbers.seeing.codec} in, ${here} pictures | ${share.toFixed(0)} % of a core | memory each 10 s: ${sizes.join(', ')} MB | sound: ${look.sound.heard.length} bursts, ${look.numbers.hearing.lost} packets lost`);
  } catch (error) { check(`${name}, minute`, false, error.message); } finally { await it.close(); }
};

/** Not in the usual run. Many calls, each with a picture from both sides. */
tests.again = async (name, port) => {
  const it = await open(name, port);
  try {
    const sizes = [];
    for (let n = 1; n <= 30; n++) {
      await connect(it, n % 2 ? 'page' : 'native');
      await it.until('pictures are possible', async () => (await it.state()).canVideo && (await it.look()).canVideo);
      await it.native('camera', true);
      await it.run(() => void window.page.call.camera(true));
      await it.until('pictures', async () => (await it.look()).seen.frames > 5);
      await it.native('hangUp');
      await it.until('both end', async () => (await it.state()).phase === 'idle' && (await it.look()).phase === 'idle');
      if (n === 1 || n % 5 === 0) sizes.push(footprint(it.child).toFixed(0));
    }
    const threads = execFileSync('ps', ['-M', '-p', String(it.child.pid)]).toString().trim().split('\n').length - 1;
    check(`${name}, 30 calls`, sizes.at(-1) - sizes[2] < 15, `memory after 1, 5, 10 ... 30: ${sizes.join(', ')} MB; ${threads} threads at the end`);
  } catch (error) { check(`${name}, 30 calls`, false, error.message); } finally { await it.close(); }
};

async function picture(it, label, kind, from, seconds) {
  const switched = (on) => (from === 'native' ? it.native(kind, on) : it.run(([kind, on]) => void window.page.call[kind](on), [kind, on]));
  const count = async () => (from === 'native' ? it.run(() => window.page.pictures.length) : (await it.look()).seen.frames);
  const before = await count();
  const asked = Date.now();
  await switched(true);
  await it.until('a picture', async () => (await count()) > before);
  const first = Date.now() - asked;
  await sleep(4000); // until the bit rate has grown
  const stats = async () => (from === 'native' ? it.run(() => window.page.stats()) : (await it.look()).numbers);
  const sender = async () => (from === 'native' ? (await it.look()).numbers : it.run(() => window.page.stats()));
  // The native program makes 30 pictures a second. A busy page makes fewer.
  const painted = () => (from === 'native' ? null : it.run(() => window.page.painted()));
  const [a, b, c, made, start] = [usage(it.child), await stats(), await sender(), await painted(), Date.now()];
  await sleep(seconds * 1000);
  const [d, e, f, all, now] = [usage(it.child), await stats(), await sender(), await painted(), Date.now()];
  const times = (from === 'native' ? await it.run(() => window.page.pictures) : (await it.look()).seen.times).filter(([time]) => time > start && time <= now);
  const span = (now - start) / 1000;
  const waits = times.map(([, delay]) => delay).filter((delay) => delay !== null);
  const gaps = times.slice(1).map(([time], i) => time - times[i][0]);
  const fps = times.length / span;
  const { seeing: seen } = e;
  const show = f.showing;
  const source = made === null ? 30 : (all - made) / span;
  // What a busy page does not capture is not the fault of the call.
  const encoded = (show.frames - c.showing.frames) / span;
  check(label, encoded > 20 && fps > encoded * 0.85 && waits.length > times.length * 0.9, [
    `${show.codec} ${show.width}x${show.height}`, `${fps.toFixed(1)} fps seen of ${source.toFixed(1)} made, ${encoded.toFixed(1)} encoded, ${((seen.frames - b.seeing.frames) / span).toFixed(1)} decoded`,
    `delay ${median(waits)?.toFixed(0)} ms, 95 % under ${high(waits)?.toFixed(0)}`, `longest gap ${Math.max(...gaps).toFixed(0)} ms`,
    `${((show.bytes - c.showing.bytes) * 8 / span / 1e6).toFixed(1)} Mbit/s`,
    `encoder ${show.encoder}`, `decoder ${seen.decoder}`,
    `native ${((d.seconds - a.seconds) / span * 100).toFixed(0)} % of a core, ${d.memory.toFixed(0)} MB`,
    `first picture after ${first} ms`, `limit ${show.limit}`,
  ].join(' | '));
  // A picture that stops must count as none.
  if (from === 'page') {
    await it.run(() => { window.page.freeze = true; });
    await sleep(1500);
    const still = await count();
    await sleep(1500);
    info(`${label}, frozen`, `${(await count()) - still} pictures in 1.5 s`);
    await it.run(() => { window.page.freeze = false; });
  }
  await switched(false);
  await sleep(1200);
  const last = await count();
  await sleep(1500);
  check(`${label}: stops`, (await count()) === last, `${(await count()) - last} pictures in 1.5 s`);
}

const names = process.argv.slice(2);
const browsers = names.filter((it) => ['chromium', 'webkit'].includes(it));
const chosen = names.filter((it) => it in tests);
let port = Number(process.env.PORT ?? 8990);
for (const test of chosen.length ? chosen : ['calls', 'relay', 'pictures']) {
  for (const browser of browsers.length ? browsers : ['chromium', 'webkit']) await tests[test](browser, String(port++));
}
console.log(failures.length ? `${failures.length} failed` : 'all passed');
process.exit(failures.length ? 1 : 0);

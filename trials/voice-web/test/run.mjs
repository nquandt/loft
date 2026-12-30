// node test/run.mjs [chromium|webkit] [chromium|webkit]     the caller and the one who answers
import { playwright, sleep, slowNetwork, startPage, startRelay, udpGate, until } from './lib.mjs';

const names = [process.argv[2] ?? 'chromium', process.argv[3] ?? process.argv[2] ?? 'chromium'];
const label = names.join(' to ');
// PUBLIC=1: the relays of iroh and a STUN server on the internet, and only the tests that ask them.
const { PUBLIC } = process.env;
const relay = PUBLIC ? { url: '', bytes: async () => 0 } : await startRelay();
const options = {
  chromium: { args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=user-gesture-required'] },
  webkit: {}, // has a pretend microphone of its own
};
// One browser for each side: WebKit takes the microphone from a page when another page uses it.
const browsers = await Promise.all(names.map((name) => playwright[name].launch(options[name])));

let failures = 0;
async function test(name, run) {
  if (PUBLIC && !/^delay, (direct|relay)$/.test(name)) return;
  const pages = [];
  try {
    const result = await run(async (env, query = '', before) => {
      const url = await startPage({ RELAYS: relay.url, ...(PUBLIC && { STUN: 'stun:stun.cloudflare.com:3478' }), ...env });
      for (const browser of browsers) {
        const page = await (await browser.newContext({ permissions: ['microphone'] })).newPage();
        page.on('pageerror', (error) => console.log(`  page error: ${error.message}`));
        pages.push(page);
        await before?.(page, pages.length);
        await page.goto(url + query);
      }
      for (const page of pages) await ready(page);
      return pages;
    });
    console.log(`PASS [${label}] ${name}${result ? ` ${JSON.stringify(result)}` : ''}`);
  } catch (error) {
    failures++;
    console.log(`FAIL [${label}] ${name}: ${error.message.split('\n')[0]}`);
    for (const page of pages) console.log((await page.textContent('#log', { timeout: 1000 }).catch(() => '')).replace(/^/gm, '    '));
  }
  for (const page of pages) await page.context().close().catch(() => {});
}

const state = (page) => page.evaluate(() => trial.state());
const phase = async (page, name, ms = 8000) => until(async () => (await state(page)).phase === name, ms, `phase ${name}`);
const path = async (page, name, ms = 8000) => until(async () => (await state(page)).path === name, ms, `path ${name}`);
const ready = (page) => until(() => page.evaluate(() => !document.querySelector('#main').disabled && trial.pipe()?.round_trip() !== undefined).catch(() => false), 15_000, 'page and relay ready');
// With the keyboard, because Playwright cannot click in this WebKit. It counts as a tap too.
const tap = (page, id = 'main') => page.press(`#${id}`, 'Enter');
/** The loudest moment, because the pretend microphone only beeps now and then. */
const loudest = (page, ms = 1600) => page.evaluate(async (time) => {
  let most = 0;
  for (const end = Date.now() + time; Date.now() < end; await new Promise((r) => setTimeout(r, 20))) most = Math.max(most, trial.level());
  return Number(most.toFixed(3));
}, ms);
function check(ok, what) { if (!ok) throw new Error(what); }
async function call([a, b]) {
  await tap(a);
  await phase(b, 'ringing');
  const from = Date.now();
  await tap(b);
  await phase(a, 'talking');
  await phase(b, 'talking');
  return Date.now() - from;
}
async function bothHear(pages) {
  const levels = await Promise.all(pages.map((page) => loudest(page)));
  check(levels.every((it) => it > 0.01), `sound on both sides: ${levels}`);
  return levels;
}
async function muteAndHangUp(pages) {
  const [a, b] = pages;
  await tap(a, 'mute');
  await until(async () => !(await state(b)).peerMic, 2000, 'the peer learns of the mute');
  await sleep(600);
  const [silent, other] = await Promise.all([loudest(b), loudest(a)]);
  check(silent < 0.003 && other > 0.01, `mute is silent for the peer only: ${silent}, ${other}`);
  await tap(a, 'mute');
  await sleep(300);
  await bothHear(pages);
  await tap(b);
  await phase(a, 'idle', 2000);
  await phase(b, 'idle', 2000);
  check((await state(a)).reason === 'hung up', 'the reason arrives');
}

await test('direct: sound, mute, hang up', async (open) => {
  const pages = await open({});
  const before = await relay.bytes();
  const ms = await call(pages);
  for (const page of pages) await path(page, 'direct');
  const levels = await bothHear(pages);
  const { pair } = await pages[0].evaluate(() => trial.call.inspect());
  const idle = await relay.bytes() - before;
  check(idle < 20_000, `no voice on the relay: ${idle} bytes`);
  await muteAndHangUp(pages);
  return { answer_to_talking_ms: ms, levels, pair, relay_bytes: idle };
});

await test('relay only: sound, mute, hang up', async (open) => {
  const pages = await open({}, '&relay');
  const ms = await call(pages);
  for (const page of pages) await path(page, 'relay');
  const before = await relay.bytes();
  const from = Date.now();
  const levels = await bothHear(pages);
  const rate = Math.round((await relay.bytes() - before) * 8 / (Date.now() - from));
  const stats = await Promise.all(pages.map((page) => page.evaluate(async () => (await trial.call.inspect()).relay)));
  check(rate > 10, `the relay server carries the voice: ${rate} kbit/s`);
  await muteAndHangUp(pages);
  return { answer_to_talking_ms: ms, levels, both_ways_kbit_s: rate, stats };
});

await test('a reload ends the call, and the next one works', async (open) => {
  const pages = await open({});
  await call(pages);
  await pages[0].reload();
  const ms = await phase(pages[1], 'idle', 3000);
  for (const page of pages) await ready(page);
  await sleep(300);
  await call(pages);
  const levels = await bothHear(pages);
  // Now from the side that did not reload.
  await tap(pages[0]);
  await phase(pages[1], 'idle');
  await call([pages[1], pages[0]]);
  await bothHear(pages);
  return { other_side_knows_after_ms: ms, levels };
});

await test('a peer that vanishes ends the call', async (open) => {
  const mute = (page) => page.addInitScript(() => addEventListener('pagehide', (event) => event.stopImmediatePropagation(), true));
  const pages = await open({ LIMITS: '{"lost":3000}' }, '', mute);
  await call(pages);
  await pages[0].goto('about:blank');
  const ms = await phase(pages[1], 'idle', 20_000);
  const { reason } = await state(pages[1]);
  check(reason === 'lost', reason);
  return { reason, ms };
});

await test('both call at once, decline, and no microphone', async (open) => {
  const pages = await open({}, '', (page, number) => page.addInitScript((n) => {
    if (n === 2) addEventListener('refuse', () => { MediaDevices.prototype.getUserMedia = () => Promise.reject(new DOMException('no', 'NotAllowedError')); });
  }, number));
  const [a, b] = pages;
  await Promise.all([a, b].map((page) => page.evaluate(() => trial.now.start())));
  await phase(a, 'talking');
  await phase(b, 'talking');
  await bothHear(pages);
  await tap(a);
  await phase(b, 'idle');
  await tap(a);
  await phase(b, 'ringing');
  await b.evaluate(() => trial.now.hangUp());
  await phase(a, 'idle');
  check((await state(a)).reason === 'declined', 'declined');
  await b.evaluate(() => dispatchEvent(new Event('refuse')));
  await tap(a);
  await phase(b, 'ringing');
  await tap(b);
  await phase(a, 'idle');
  check((await state(a)).reason === 'no microphone', 'no microphone');
});

await test('the microphone comes back after the system took it, direct and on the relay', async (open) => {
  for (const query of ['', '&relay']) {
    const pages = await open({}, query, (page) => page.addInitScript(() => {
      const ask = MediaDevices.prototype.getUserMedia;
      MediaDevices.prototype.getUserMedia = async function (wanted) { return globalThis.microphone = await ask.call(this, wanted); };
    }));
    await call(pages);
    await bothHear(pages);
    await pages[0].evaluate(() => microphone.getAudioTracks()[0].stop());
    await sleep(500);
    check(await loudest(pages[1]) < 0.003, 'silent without the microphone');
    // What an iPhone does when the person opens the app again.
    await pages[0].evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await sleep(1500);
    await bothHear(pages);
    for (const page of pages.splice(0)) await page.context().close();
  }
});

await test('direct path dies: goes to the relay and comes back', async (open) => {
  const gate = udpGate();
  const pages = await open({ LIMITS: '{"retryDirect":3000}' }, '', gate.watch);
  await call(pages);
  for (const page of pages) await path(page, 'direct');
  const through = gate.packets;
  check(through > 0, 'the voice goes through the gate');
  gate.open = false;
  const silence = await until(async () => (await Promise.all(pages.map(state))).every((it) => it.path === 'relay'), 15_000, 'both on the relay');
  await sleep(500);
  const levels = await bothHear(pages);
  gate.open = true;
  const back = await until(async () => (await Promise.all(pages.map(state))).every((it) => it.path === 'direct'), 30_000, 'both direct again');
  await bothHear(pages);
  return { to_relay_ms: silence, levels, back_to_direct_ms: back };
});

// Both pages run on one machine, so they share a clock. This is from the source of the sound to
// what the other page plays, without microphone and loudspeaker hardware.
const beeps = (page) => page.addInitScript(() => {
  globalThis.testMicrophone = async () => {
    const context = new AudioContext();
    await context.resume();
    const [tone, gain, out] = [context.createOscillator(), context.createGain(), context.createMediaStreamDestination()];
    gain.gain.value = 0;
    tone.frequency.value = 800;
    tone.connect(gain).connect(out);
    tone.start();
    globalThis.beeped = [];
    setInterval(() => {
      const at = context.currentTime + 0.1;
      gain.gain.setValueAtTime(0.5, at).setValueAtTime(0, at + 0.1);
      beeped.push(performance.timeOrigin + performance.now() + 100);
    }, 1000);
    return out.stream;
  };
  globalThis.listen = async (ms) => {
    const context = new AudioContext();
    await context.resume();
    const analyser = context.createAnalyser();
    analyser.fftSize = 256;
    context.createMediaStreamSource(trial.now.heard()).connect(analyser);
    const samples = new Float32Array(256);
    const heard = [];
    let quiet = 0;
    for (const end = Date.now() + ms; Date.now() < end; await new Promise((r) => setTimeout(r, 2))) {
      analyser.getFloatTimeDomainData(samples);
      const time = performance.timeOrigin + performance.now();
      if (!samples.some((it) => Math.abs(it) > 0.1)) quiet ||= time;
      else { if (quiet && time - quiet > 300) heard.push(time); quiet = 0; }
    }
    return heard;
  };
});
async function delay([from, to]) {
  const heard = await to.evaluate(() => listen(9000));
  const beeped = await from.evaluate(() => globalThis.beeped);
  // The nearest beep before each sound. Beeps come every second, so this holds below a second.
  const late = heard.map((time) => time - beeped.filter((it) => it <= time).at(-1)).filter(Number.isFinite).sort((x, y) => x - y);
  check(late.length >= 5, `hears the beeps: ${late.length}`);
  return { median_ms: Math.round(late[Math.floor(late.length / 2)]), most_ms: Math.round(late.at(-1)), beeps: late.length };
}
for (const [name, query, network] of [
  ['direct', '', null],
  ['relay', '&relay', null],
  ['relay, bad network (each way 40 to 70 ms, 1 of 100 packets 250 ms late)', '&relay', { delay: 20, jitter: 15, stallEvery: 100, stall: 250 }],
]) {
  await test(`delay, ${name}`, async (open) => {
    const env = network ? { RELAYS: await slowNetwork(relay.port, network) } : {};
    const pages = await open(env, query, beeps);
    await call(pages);
    await sleep(1500);
    const result = await delay(pages);
    const stats = query ? await pages[1].evaluate(async () => ({ ...(await trial.call.inspect()).relay, round_trip: Math.round(trial.pipe().round_trip()) })) : undefined;
    return { ...result, stats };
  });
}

console.log(failures ? `${failures} FAILED` : 'all passed');
process.exit(failures ? 1 : 0);

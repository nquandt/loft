// The full local test: node test/run.mjs [chromium|webkit]
import { execFileSync } from "node:child_process";
import { native, playwright, sleep, start, startRelay, startServer, stopAll } from "./lib.mjs";

const name = process.argv[2] ?? "chromium";
let failures = 0;
function report(ok, text, data) {
  if (!ok) failures++;
  console.log(`${ok ? "PASS" : "FAIL"} [${name}] ${text}${data === undefined ? "" : ` ${JSON.stringify(data)}`}`);
}

const relayA = await startRelay(3340);
const relayB = await startRelay(3341);
const server = await startServer(["--relay", relayA.url]);
const browser = await playwright[name].launch();

async function open(url = server.url) {
  const page = await browser.newPage();
  page.on("pageerror", (e) => console.log("page error:", e.message));
  await page.goto(url);
  return page;
}
const relayBytes = async (relay = relayA) => {
  const { sent, received } = await relay.bytes();
  return sent + received;
};
const status = (page) => page.evaluate(() => trial.status());
const message = (page) => page.evaluate(async () => JSON.parse(await trial.node().message("hi")));
const download = (page, size, video = false) =>
  page.evaluate(async ([v, s]) => JSON.parse(await trial.node().download(v, s)), [video, size]);
const upload = (page, size, { video = false, force = false } = {}) =>
  page.evaluate(async ([v, s, f]) => JSON.parse(await trial.node().upload(v, s, f)), [video, size, force]);
const goDirect = (page, options) =>
  page.evaluate((o) => trial.goDirect(o).then((r) => r, (e) => ({ error: e.message })), options);

async function until(check, ms) {
  const from = Date.now();
  while (Date.now() - from < ms) {
    if (await check()) return Date.now() - from;
    await sleep(25);
  }
  return null;
}

async function onRelayOnly(page, label) {
  const reply = await message(page);
  report(reply.text === "hi" && reply.path.relay && reply.peer_path.relay, `${label}: message arrives and both sides report the relay`, reply);
  const small = await download(page, 4_000_000);
  report(small.bytes === 4_000_000, `${label}: 4 MB file is accepted`, small);
  const before = await relayBytes();
  const refused = [
    await download(page, 6_000_000),
    await upload(page, 6_000_000),
    await upload(page, 6_000_000, { force: true }),
    await download(page, 1_000, true),
    await upload(page, 1_000, { video: true, force: true }),
  ];
  const used = (await relayBytes()) - before;
  report(refused.every((r) => r.refused && r.bytes === 0) && used < 20_000, `${label}: 6 MB file and video are refused by each side`, {
    reasons: refused.map((r) => r.refused),
    relay_bytes: used,
  });
}

async function directTests(page) {
  await page.evaluate(() => trial.connect());
  await onRelayOnly(page, "before WebRTC");
  const relayRtt = await page.evaluate(() => trial.pings(200));
  const ready = await goDirect(page);
  report(!ready.error, "goes direct", ready);
  const pair = await page.evaluate(() => trial.icePair());
  report(pair && !JSON.stringify(pair).includes('"relay '), "ICE pair in the page is not a TURN relay", pair);
  await until(async () => (await server.info()).ice_pair, 5000);
  report((await server.info()).ice_pair, "ICE pair on the desktop", (await server.info()).ice_pair);
  report(true, "round trip, relay and then direct", { relay: relayRtt, direct: await page.evaluate(() => trial.pings(200)) });
  for (const [label, transfer] of [["to page", download], ["to desktop", upload]]) {
    for (let i = 0; i < 3; i++) {
      const before = await relayBytes();
      const result = await transfer(page, 50_000_000);
      const relay = (await relayBytes()) - before;
      report(result.bytes === 50_000_000 && relay < 20_000, `50 MB ${label}, relay server counter stays flat`, {
        mbit_per_s: Math.round(result.mbit_per_s),
        relay_server_bytes: relay,
      });
    }
  }
  const video = await download(page, 1_000_000, true);
  report(video.bytes === 1_000_000, "video is accepted on the direct path");
}

async function changeTests(page) {
  for (let round = 1; round <= 2; round++) {
    await server.get("/block");
    const sent = message(page);
    const page_ms = await until(async () => !(await status(page)).direct, 30_000);
    const stalled = await sent;
    report(page_ms !== null, `round ${round}: UDP blocked, page reports the relay`, { page_ms, message_sent_at_block_took_ms: Math.round(stalled.ms) });
    // The desktop can be later than the page.
    const desktop_ms = await until(async () => (await message(page)).peer_path.relay, 30_000);
    report(desktop_ms !== null, `round ${round}: desktop reports the relay too`, { extra_ms: desktop_ms });
    await onRelayOnly(page, `round ${round} after the block`);
    const failed = await goDirect(page);
    report(failed.error, `round ${round}: no direct path while blocked`, failed);
    await server.get("/unblock");
    const back = await goDirect(page);
    const reply = await message(page);
    report(!back.error && reply.path === "web_rtc" && reply.peer_path === "web_rtc", `round ${round}: back to direct on the same connection`, back);
    const file = await download(page, 6_000_000);
    report(file.bytes === 6_000_000, `round ${round}: 6 MB file is accepted again`);
  }
}

async function renewTest(page) {
  const renewed = await goDirect(page);
  const reply = await message(page);
  report(!renewed.error && renewed.direct_ms < 3000 && reply.path === "web_rtc" && reply.ms < 1000, "a new channel replaces a working one without a stall", { renewed, message_ms: reply.ms });
}

async function cutTest(page, label, run) {
  const before = await relayBytes();
  const transfer = page.evaluate(run).then((r) => r, (e) => ({ error: e.message.split("\n")[0] }));
  await sleep(400);
  await server.get("/block");
  const result = await transfer;
  await sleep(3000);
  report(result.error, `path lost during a 200 MB transfer ${label}: transfer stops`, { ...result, relay_server_bytes: (await relayBytes()) - before });
  await until(async () => !(await status(page)).direct, 30_000);
  await server.get("/unblock");
  const back = await goDirect(page);
  report(!back.error, "direct again after the cut", back);
}

async function nativeAtTheSameTime(page) {
  const id = (await server.info()).id;
  const peer = start("peer", native, ["peer", id, "--relay", relayA.url, "--seconds", "6"]);
  await sleep(500);
  const file = await download(page, 50_000_000);
  await new Promise((done) => peer.child.on("exit", done));
  const got = peer.text.match(/got (\d+) bytes in (\S+),/);
  const last = peer.text.trim().split("\n").at(-1);
  const page_path = (await message(page)).path;
  report(got?.[1] === "50000000" && last.includes("Ip in") && file.bytes === 50_000_000 && page_path === "web_rtc", "a native peer uses IP while the page uses WebRTC", {
    native_50_MB_in: got?.[2],
    page_mbit_per_s: Math.round(file.mbit_per_s),
    last,
  });
}

async function noCandidates() {
  const page = await open();
  await page.evaluate(() => trial.connect());
  const result = await goDirect(page, { noCandidates: true });
  report(result.error, "no ICE candidates: direct path fails", result);
  await onRelayOnly(page, "no ICE candidates");
  await page.close();
}

async function workerTest(page) {
  const result = await page.evaluate(async () => {
    const info = await trial.info;
    const worker = new Worker("worker.js", { type: "module" });
    const reply = () => new Promise((done) => (worker.onmessage = (e) => done(e.data)));
    let wait = reply();
    worker.postMessage({ id: info.id, relay: info.relays[0] });
    const inWorker = await wait;
    let transfer;
    try {
      const channel = new RTCPeerConnection().createDataChannel("x");
      wait = reply();
      worker.postMessage({ channel }, [channel]);
      transfer = await Promise.race([wait, new Promise((d) => setTimeout(() => d("no answer"), 3000))]);
    } catch (error) {
      transfer = String(error);
    }
    worker.terminate();
    return { ...inWorker, transfer };
  });
  report(!result.error, "iroh over the relay runs in a worker. WebRTC there:", result);
}

async function relayChoice() {
  // The desktop lives on A. The page's own list has only B.
  let page = await open();
  const [a, b] = [await relayBytes(relayA), await relayBytes(relayB)];
  await page.evaluate(([relay, home]) => trial.connect({ relay, home: [home] }), [relayA.url, relayB.url]);
  await download(page, 1_000_000);
  report((await status(page)).path.relay[0] === relayA.url, "a page that knows only relay B reaches a desktop on relay A", {
    A_bytes: (await relayBytes(relayA)) - a,
    B_bytes: (await relayBytes(relayB)) - b,
    page_home: (await status(page)).home,
  });
  await page.close();

  page = await open();
  const wrong = await page.evaluate(([relay]) => trial.connect({ relay }).then(() => "connected", (e) => e.message), [relayB.url]);
  report(wrong !== "connected", "dialing the desktop on a relay where it does not live fails", wrong);
  await page.close();

  // A desktop that trusts A as its own relay, and also knows B.
  const own = await startServer(["--own-relay", relayA.url, "--relay", relayB.url], 8788);
  const homes = (await own.info()).relays;
  report(homes.length === 1, "with two relays in the list, iroh picks one home by latency", homes);
  page = await open(own.url);
  await page.evaluate(([relay, a]) => trial.connect({ relay, own: [a] }), [homes[0], relayA.url]);
  const big = await download(page, 6_000_000);
  report((big.bytes === 6_000_000) === (homes[0] === relayA.url), "6 MB passes on an own relay only", { home: homes[0], big });
  await page.close();
  const hosted = await startServer(["--own-relay", relayA.url], 8789);
  page = await open(hosted.url);
  await page.evaluate(() => trial.connect());
  report((await download(page, 6_000_000)).bytes === 6_000_000, "6 MB passes on the own relay");
  const id = (await hosted.info()).id;
  const peer = start("peer", native, ["peer", id, "--relay", relayB.url, "--relay", relayA.url, "--seconds", "2"]);
  await new Promise((done) => peer.child.on("exit", done));
  report(peer.text.includes("peer sees"), "a dial that lists a wrong relay and the right one connects", peer.text.split("\n")[0]);
  // Lose the home relay.
  const [homeRelay, other] = homes[0] === relayA.url ? [relayA, relayB] : [relayB, relayA];
  homeRelay.program.child.kill("SIGKILL");
  const moved = await until(async () => (await own.info()).relays[0] === other.url, 90_000);
  report(moved !== null, "home relay dies, desktop moves to the other relay", { ms: moved });
  await page.close();
}

/** Stops every process of the browser, much as iOS suspends a web app. */
async function suspendTest(seconds) {
  const page = await open();
  await page.evaluate(() => trial.connect());
  await goDirect(page);
  const table = execFileSync("ps", ["-axo", "pid=,ppid="], { encoding: "utf8" }).trim().split("\n").map((l) => l.trim().split(/\s+/).map(Number));
  const family = [process.pid];
  for (const parent of family) family.push(...table.filter(([, ppid]) => ppid === parent).map(([pid]) => pid));
  const ours = new Set([process.pid, relayA.program.child.pid, relayB.program.child.pid, server.program.child.pid]);
  // WebKit's helpers are not children of the browser, so find them by path.
  const helpers = execFileSync("ps", ["-axo", "pid=,command="], { encoding: "utf8" }).split("\n").filter((l) => l.includes(process.env.PLAYWRIGHT_BROWSERS_PATH)).map((l) => parseInt(l));
  const pids = [...new Set([...family, ...helpers])].filter((pid) => pid && !ours.has(pid));
  const signal = (name) => pids.forEach((pid) => { try { process.kill(pid, name); } catch {} });
  signal("SIGSTOP");
  await sleep(seconds * 1000);
  signal("SIGCONT");
  const at_wake = await status(page);
  const reply = await page.evaluate(() =>
    Promise.race([
      trial.node().message("back").then((r) => JSON.parse(r), (e) => ({ error: e.message })),
      new Promise((d) => setTimeout(() => d({ error: "no reply in 15 s" }), 15_000)),
    ]),
  );
  const later = await status(page);
  let recovery;
  const began = Date.now();
  if (later.closed || reply.error) await page.evaluate(() => trial.connect());
  recovery = { ...(await goDirect(page)), total_ms: Date.now() - began, new_connection: Boolean(later.closed || reply.error) };
  report(!recovery.error, `browser suspended for ${seconds} s, then direct again`, {
    stopped_processes: pids.length,
    at_wake: at_wake.closed ?? at_wake.path,
    first_message: reply,
    later: later.closed ?? later.path,
    recovery,
  });
  await page.close();
}

const only = process.argv[3];
const want = (part) => !only || only.split(",").includes(part);
try {
  const page = await open();
  if (want("direct")) await directTests(page);
  else {
    await page.evaluate(() => trial.connect());
    await goDirect(page);
  }
  if (want("native")) await nativeAtTheSameTime(page);
  if (want("change")) await changeTests(page);
  if (want("renew")) await renewTest(page);
  if (want("cut")) {
    await cutTest(page, "to the page", () => trial.node().download(false, 200e6));
    await cutTest(page, "to the desktop", () => trial.node().upload(false, 200e6, false));
  }
  if (want("worker")) await workerTest(page);
  if (want("none")) await noCandidates();
  await page.close();
  if (want("suspend")) for (const seconds of [5, 20, 60]) await suspendTest(seconds);
  if (want("relay")) await relayChoice();
} catch (error) {
  report(false, `stopped: ${error.stack}`);
}
if (failures || process.env.LOG) console.log(server.program.text);
await browser.close();
stopAll();
console.log(`${failures} failures`);
process.exit(failures ? 1 : 0);

// Calls between the desktop program and real browsers, with test tones. No microphone is opened
// and nothing is audible. TOOLS: a folder with `pw/`, which has the npm package `playwright`.
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const tools = process.env.TOOLS;
if (!tools) throw new Error("set TOOLS, see README.md");
process.env.PLAYWRIGHT_BROWSERS_PATH ??= join(tools, "browsers");
const playwright = createRequire(join(tools, "pw/"))("playwright");
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const running = new Set();
process.on("exit", () => running.forEach((child) => child.kill("SIGKILL")));

function start(program, args, pattern) {
  const child = spawn(join(root, "target/release", program), args, { cwd: root });
  running.add(child);
  let text = "";
  return new Promise((done, fail) => {
    for (const stream of [child.stdout, child.stderr]) {
      stream.on("data", (data) => {
        text += data;
        if (process.env.VERBOSE) process.stdout.write(data);
        const match = text.match(pattern);
        if (match) done({ child, match });
      });
    }
    child.on("exit", (code) => fail(new Error(`${program} stopped (${code}): ${text}`)));
  });
}

const median = (values) => [...values].sort((a, b) => a - b)[values.length >> 1];
const delays = (sent, heard) =>
  heard.map((time) => time - sent.findLast((sent) => sent <= time)).filter((delay) => !Number.isNaN(delay));
const percent = (share) => `${(share * 100).toFixed(1)} %`;

const failures = [];
function check(name, passed, detail) {
  if (!passed) failures.push(name);
  console.log(`${passed ? "pass" : "FAIL"}  ${name}${detail ? `: ${detail}` : ""}`);
}

async function call(browserName, name, { args = [], options = {}, seconds = 12, limit = 250, more } = {}) {
  const label = `${browserName}, ${name}`;
  const { child, match } = await start("voice", ["serve", "--http", "127.0.0.1:0", ...args], /page (http\S+)/);
  const browser = await playwright[browserName].launch({
    args: browserName === "chromium" ? ["--mute-audio"] : [],
  });
  try {
    const page = await browser.newPage();
    page.on("pageerror", (error) => console.log(`${label}: ${error}`));
    await page.goto(match[1]);
    await page.evaluate((options) => (window.page.options = options), options);
    // A real click misses in headless WebKit. A key counts as a gesture too, which sound needs.
    await page.press("#tone", "Enter");
    await page.waitForFunction(() => document.querySelector("#state").textContent === "connected", null, {
      timeout: 20_000,
    });
    const get = async () => (await fetch(`${match[1]}/log`)).json();
    const post = (path) => fetch(match[1] + path, { method: "POST" });
    await sleep(seconds * 1000);
    const there = await page.evaluate(async () => ({ ...window.page, connection: 0, probe: 0, stats: await window.page.stats() }));
    const here = await get();
    const toBrowser = delays(here.sent, there.heard);
    const toDesktop = delays(there.sent, here.heard);
    check(`${label}: connects`, there.setup < 5000, `${there.setup.toFixed(0)} ms, ${there.stats.local} to ${there.stats.remote}`);
    check(
      `${label}: desktop is heard in the browser`,
      toBrowser.length >= seconds - 2 && median(toBrowser) < limit,
      `${toBrowser.length} bursts, ${median(toBrowser)?.toFixed(0)} ms, buffer ${there.stats.buffered.toFixed(0)} ms, lost ${percent(there.stats.lost)}, made up ${percent(there.stats.concealed)}`,
    );
    check(
      `${label}: browser is heard on the desktop`,
      toDesktop.length >= seconds - 2 && median(toDesktop) < limit,
      `${toDesktop.length} bursts, ${median(toDesktop)?.toFixed(0)} ms, buffer ${here.buffered} ms, made up ${percent(here.concealed)}`,
    );
    await more?.({ label, page, get, post, there });
  } catch (error) {
    check(label, false, error);
  } finally {
    await browser.close();
    running.delete(child);
    child.removeAllListeners("exit");
    child.kill();
  }
}

async function muteAndEnd({ label, page, get, post }) {
  const heard = () => page.evaluate(() => window.page.heard.length);
  await post("/mute?on=true");
  await sleep(1500);
  let before = await heard();
  await sleep(2500);
  check(`${label}: muted desktop is silent`, (await heard()) === before);
  await post("/mute?on=false");
  await sleep(2500);
  check(`${label}: heard again after mute`, (await heard()) > before);

  await page.evaluate(() => window.page.probe.port.postMessage(true));
  await sleep(1500);
  before = (await get()).heard.length;
  await sleep(2500);
  const muted = await get();
  check(`${label}: muted browser is silent`, muted.heard.length === before && muted.state === "Connected");

  const steps = async () => (await get()).steps;
  await post("/end");
  const ended = Date.now();
  await page.waitForFunction(() => /closed|failed|disconnected/.test(document.querySelector("#state").textContent), null, {
    timeout: 15_000,
  });
  const last = await steps();
  await sleep(300);
  check(`${label}: desktop ends`, (await steps()) === last, `the browser knew after ${Date.now() - ended - 300} ms`);
}

async function browserEnds({ label, page, get }) {
  await page.evaluate(() => window.page.connection.close());
  const ended = Date.now();
  while ((await get()).state !== "Ended" && Date.now() - ended < 40_000) await sleep(50);
  check(`${label}: browser ends`, (await get()).state === "Ended", `the desktop knew after ${Date.now() - ended} ms`);
}

const turn = await start("examples/turn", [], /(turn:\S+) (\S+)/);
const relay = {
  iceTransportPolicy: "relay",
  iceServers: [{ urls: turn.match[1], username: "trial", credential: turn.match[2] }],
};
async function overRelay({ label, there }) {
  check(`${label}: uses the relay`, there.stats.local === "relay");
}

const bad = ["--loss", "0.05", "--jitter", "40"];
await Promise.all(
  ["chromium", "webkit"].flatMap((browser) => [
    call(browser, "good network", { more: muteAndEnd }),
    call(browser, "5 % loss and 40 ms jitter", { args: bad, seconds: 20 }),
    call(browser, "the desktop calls", { options: { desktopCalls: true }, seconds: 6, more: browserEnds }),
    call(browser, "only a TURN server", { options: relay, seconds: 6, more: overRelay }),
  ]),
);
console.log(failures.length ? `${failures.length} failed` : "all passed");
process.exit(failures.length ? 1 : 0);

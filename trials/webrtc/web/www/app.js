import init, { Node } from "./pkg/web.js";

const $ = (id) => document.getElementById(id);
const wasm = init();
// Loaded with the page, so the test still works after the phone leaves Wi-Fi.
const info = fetch("info").then((r) => r.json());
let node;

function log(kind, text) {
  const item = document.createElement("li");
  item.className = kind;
  const word = { pass: "PASS", fail: "FAIL", note: "Note" }[kind];
  item.innerHTML = `<b>${word}</b> `;
  item.append(`${new Date().toLocaleTimeString()} ${text}`);
  $("log").append(item);
  // Also shown on the desktop, when the page can still reach it.
  fetch("log", { method: "POST", body: `${kind} ${text}` }).catch(() => {});
}

const status = () => JSON.parse(node.status());

/** The ICE pair in use, from the browser. */
async function icePair() {
  const pc = node?.peer_connection();
  if (!pc) return null;
  const stats = await pc.getStats();
  let pair;
  for (const s of stats.values()) {
    if (s.type === "transport" && s.selectedCandidatePairId) pair = stats.get(s.selectedCandidatePairId);
  }
  if (!pair) {
    for (const s of stats.values()) {
      if (s.type === "candidate-pair" && s.nominated && s.state === "succeeded") pair = s;
    }
  }
  if (!pair) return null;
  const side = (id) => {
    const c = stats.get(id);
    return c ? `${c.candidateType} ${c.address || c.ip || "(hidden)"}:${c.port} ${c.protocol}` : "?";
  };
  return {
    local: side(pair.localCandidateId),
    remote: side(pair.remoteCandidateId),
    rtt_ms: pair.currentRoundTripTime * 1000,
    sent: pair.bytesSent,
    received: pair.bytesReceived,
  };
}

async function connect(options = {}) {
  await wasm;
  const peer = await info;
  if (node) await node.shutdown();
  node = undefined;
  // iroh's public relay names end with a dot, which Safari's TLS is reported to reject.
  const noDot = (url) => url.replace(/\.(?=(:\d+)?\/?$)/, "");
  const relay = noDot(options.relay ?? peer.relays[0]);
  const home = (options.home ?? peer.relays).map(noDot);
  node = await Node.connect(peer.id, relay, home, options.own ?? peer.own_relays);
}

async function goDirect(options = {}) {
  const peer = await info;
  const stun = options.stun ?? (peer.page_stun ? [peer.page_stun] : []);
  return JSON.parse(await node.go_direct(stun, options.noCandidates ?? false));
}

async function pings(count) {
  const times = [];
  for (let i = 0; i < count; i++) times.push(JSON.parse(await node.message("hi")).ms);
  times.sort((a, b) => a - b);
  return { median: times[count >> 1], max: times[count - 1] };
}

async function step(name, run) {
  try {
    log("pass", `${name}: ${await run()}`);
    return true;
  } catch (error) {
    log("fail", `${name}: ${error.message ?? error}`);
    return false;
  }
}

function check(ok, text) {
  if (!ok) throw new Error(text);
  return text;
}

async function direct() {
  const ok = await step("Direct path", async () => {
    const t = await goDirect();
    return `ready in ${t.direct_ms} ms`;
  });
  if (!ok) return;
  await step("ICE pair", async () => {
    const pair = await icePair();
    return check(pair && !`${pair.local}${pair.remote}`.includes("relay "), pair ? `${pair.local} to ${pair.remote}` : "none");
  });
  await step("Message, direct", async () => `median ${(await pings(10)).median.toFixed(1)} ms`);
}

async function transfer(size) {
  await step(`${size / 1e6} MB file`, async () => {
    const before = status();
    const down = JSON.parse(await node.download(false, size));
    if (down.refused) return check(false, `refused: ${down.refused}`);
    const after = status();
    const relay = after.relay_sent + after.relay_received - before.relay_sent - before.relay_received;
    return check(relay < 200_000, `${down.mbit_per_s.toFixed(0)} Mbit/s, ${relay} bytes on the relay`);
  });
}

async function run() {
  $("run").disabled = true;
  const ok = await step("Connect through the relay", async () => {
    await connect();
    return `message ${(await pings(5)).median.toFixed(0)} ms`;
  });
  if (ok) {
    await step("6 MB file on the relay is refused", async () => {
      const got = JSON.parse(await node.download(false, 6e6));
      return check(got.refused && got.bytes === 0, got.refused ?? "it was accepted");
    });
    await direct();
    if (status().direct) await transfer(10e6);
  }
  $("run").disabled = false;
}

let last;
setInterval(() => {
  if (!node) return;
  const s = status();
  const kind = s.closed ? "Closed" : s.direct ? "Direct" : "Relay only";
  $("path").textContent = kind;
  $("path").className = s.closed ? "" : s.direct ? "direct" : "relay";
  $("detail").textContent = `Relay bytes ${s.relay_sent + s.relay_received}, direct bytes ${s.webrtc_sent + s.webrtc_received}`;
  if (last && last !== kind) log("note", `Path changed from ${last} to ${kind}`);
  last = kind;
}, 250);

let hiddenAt;
document.addEventListener("visibilitychange", async () => {
  if (document.hidden) {
    hiddenAt = Date.now();
    return;
  }
  if (!node || !hiddenAt) return;
  const away = Math.round((Date.now() - hiddenAt) / 1000);
  log("note", `Back after ${away} s in the background. State: ${status().closed ?? (status().direct ? "direct" : "relay")}`);
  await step("Message after the background", async () => {
    const late = new Promise((_, no) => setTimeout(() => no(new Error("no reply in 10 s")), 10_000));
    const reply = JSON.parse(await Promise.race([node.message("back"), late]));
    return `${reply.ms.toFixed(0)} ms, path ${JSON.stringify(reply.path)}`;
  });
});

$("run").onclick = run;
$("direct").onclick = () => node && direct();
$("big").onclick = () => node && transfer(50e6);

if (location.search.includes("auto")) run().then(() => node && transfer(50e6));

// For the automatic tests.
window.trial = { connect, goDirect, icePair, pings, status, info, node: () => node };

// Starts and stops the local programs. Everything listens on 127.0.0.1, except
// WebRTC UDP, which has to use the machine's own network address.
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const tools = process.env.TOOLS;
if (!tools) throw new Error("set TOOLS, see README.md");
process.env.PLAYWRIGHT_BROWSERS_PATH ??= join(tools, "pw/browsers");
export const playwright = createRequire(join(tools, "pw/"))("playwright");

const running = new Set();
const scratch = mkdtempSync(join(tmpdir(), "webrtc-trial-"));
export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

export function start(name, command, args) {
  const child = spawn(command, args, { cwd: root });
  running.add(child);
  child.on("exit", () => running.delete(child));
  const program = { child, text: "" };
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", (data) => {
      program.text += data;
      if (process.env.VERBOSE) process.stdout.write(`[${name}] ${data}`);
    });
  }
  program.waitFor = async (pattern, ms = 20_000) => {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(20)) {
      const match = program.text.match(pattern);
      if (match) return match;
    }
    throw new Error(`${name}: no ${pattern} in:\n${program.text}`);
  };
  return program;
}

export const native = join(root, "target/release/native");
const relayBinary = join(tools, "iroh-relay-v1.7.0/iroh-relay");

export async function startRelay(port) {
  const config = join(scratch, `relay-${port}.toml`);
  const metrics = port + 1000;
  writeFileSync(
    config,
    `http_bind_addr = "127.0.0.1:${port}"\nmetrics_bind_addr = "127.0.0.1:${metrics}"\nenable_quic_addr_discovery = false\n`,
  );
  const program = start(`relay ${port}`, relayBinary, ["-c", config]);
  for (let i = 0; i < 100; i++) {
    if (await fetch(`http://127.0.0.1:${metrics}/metrics`).then((r) => r.ok, () => false)) break;
    await sleep(50);
  }
  /** Bytes that the relay server itself counted. */
  const bytes = async () => {
    const text = await (await fetch(`http://127.0.0.1:${metrics}/metrics`)).text();
    const get = (name) => Number(text.match(new RegExp(`^\\S*${name}\\S* (\\d+)`, "m"))?.[1] ?? NaN);
    return { sent: get("bytes_sent"), received: get("bytes_recv") };
  };
  return { url: `http://127.0.0.1:${port}/`, bytes, program };
}

export async function startServer(args, port = 8787) {
  const program = start(`native ${port}`, native, ["serve", "--http", `127.0.0.1:${port}`, ...args]);
  await program.waitFor(/page http/);
  const url = `http://127.0.0.1:${port}`;
  const get = (path) => fetch(url + path);
  return { url, program, info: async () => (await get("/info")).json(), get };
}

export function stopAll() {
  for (const child of running) child.kill("SIGKILL");
}
process.on("exit", stopAll);

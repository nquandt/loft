// Runs the desktop until stopped, for a browser that you drive on this Mac.
// "public" uses the public relays and STUN, as the phone test does.
import { sleep, startRelay, startServer } from "./lib.mjs";
process.env.VERBOSE = "1";
const stun = "stun.cloudflare.com:3478";
const args =
  process.argv[2] === "public"
    ? ["--stun", stun, "--page-stun", `stun:${stun}`]
    : ["--relay", (await startRelay(3340)).url];
const server = await startServer(args, 8791);
console.log(`open ${server.url}`);
process.on("SIGTERM", () => process.exit());
process.on("SIGINT", () => process.exit());
for (;;) await sleep(1000);

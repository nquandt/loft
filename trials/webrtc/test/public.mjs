// A short check through the public iroh relays with tiny messages. Not a load test.
import { playwright, startServer, stopAll } from "./lib.mjs";

const name = process.argv[2] ?? "webkit";
const stun = "stun.cloudflare.com:3478";
const server = await startServer(["--stun", stun, "--page-stun", `stun:${stun}`]);
const browser = await playwright[name].launch();
const page = await browser.newPage();
await page.goto(server.url);
try {
  await page.evaluate(() => trial.connect());
  console.log("path", await page.evaluate(() => trial.status().path));
  console.log("round trip on the public relay, ms", await page.evaluate(() => trial.pings(5)));
  console.log("6 MB file", await page.evaluate(() => trial.node().download(false, 6e6)));
  console.log("direct", await page.evaluate(() => trial.goDirect()));
  const pair = await page.evaluate(() => trial.icePair());
  console.log("ICE types", pair.local.split(" ")[0], pair.remote.split(" ")[0]);
  console.log("path", await page.evaluate(() => trial.status().path), await page.evaluate(() => trial.pings(5)));
} catch (error) {
  console.log(`FAIL ${error.message}`);
}
console.log(server.program.text.match(/webrtc: STUN.*/g));
await browser.close();
stopAll();
process.exit();

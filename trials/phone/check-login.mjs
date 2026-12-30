// The server must run with LOGIN_WALL=1. BROWSER is webkit or chromium.
import { createRequire } from 'node:module';
const pw = createRequire(process.env.PW + '/')('playwright-core');
const browser = await pw[process.env.BROWSER].launch();
const context = await browser.newContext();
await context.addCookies([{ name: 'login', value: 'ok', url: process.env.ORIGIN }]);
const page = await context.newPage(); page.on('pageerror', (e) => console.log('error', String(e)));
await page.goto(process.env.ORIGIN);
await page.waitForFunction(() => document.getElementById('device-result').textContent !== 'Checking', null, { timeout: 15000 });
console.log(process.env.BROWSER, '|', await page.textContent('#device-result'), '| worker:',
  await page.evaluate(() => Promise.race([navigator.serviceWorker.ready.then((r) => r.active.state), new Promise((r) => setTimeout(r, 5000, 'not ready'))])));
await browser.close();

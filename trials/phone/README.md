# Trial: phone web app

Checks what an iPhone home-screen web app can do: a passkey that approves a device list, a device key that cannot be exported, a sealed push message opened while the app is closed, and offline start.

- Run: `npm install --ignore-scripts && npm start`, then open http://localhost:8931. Set `ORIGIN` to the public address when a tunnel is used.
- Check: `PW=<folder with node_modules/playwright-core> SHOT=/tmp/phone.png node check.mjs`
- Results from a phone are in `.data/results.jsonl`.

Behind a login wall such as Cloudflare Access, Safari loads worker imports and the manifest without the login cookie. The worker is therefore one file and the page carries its manifest. `check-login.mjs` tests this.

Passed in headless Chromium: passkey signature, rejection of a changed list, wrong site and wrong key, sealed push opened by the service worker, offline start. Not proven there: showing the notification, and anything about a real iPhone.

Passed on a real iPhone on 30 December 2026, from the home screen and behind Cloudflare Access: passkey made and used to approve a device list, backup key from the passkey, passkey marked as synced, device key that cannot be exported, storage promised to be kept, and a sealed message opened and shown on the lock screen. Offline start on the iPhone is not confirmed yet.

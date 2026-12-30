// Opens loft without a connection, and shows a push. One file: Safari loads a worker's imports
// without the login cookie. build.mjs fills in the two constants.
const VERSION = '__VERSION__';
const FILES = ['__FILES__'];

addEventListener('install', (event) => {
  skipWaiting();
  event.waitUntil(caches.open(VERSION).then((cache) => cache.addAll(['/', ...FILES])));
});
addEventListener('activate', (event) => event.waitUntil((async () => {
  for (const name of await caches.keys()) if (name !== VERSION) await caches.delete(name);
  await clients.claim();
})()));

addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== 'GET' || url.origin !== location.origin) return;
  if (request.mode === 'navigate' && url.pathname === '/') event.respondWith(page(request));
  else if (FILES.includes(url.pathname)) event.respondWith(kept(request, url.pathname));
});
async function kept(request, path) {
  return await caches.match(path) ?? fetch(request);
}
// The newest page if the server answers soon, else the kept one. A login page passes through.
async function page(request) {
  const old = await caches.match('/');
  const slow = new Promise((resolve) => { if (old) setTimeout(resolve, 3000, old); });
  const fresh = fetch(request).then((response) => response.status >= 500 && old ? old : response, (error) => {
    if (old) return old;
    throw error;
  });
  return Promise.race([fresh, slow]);
}

// Below, build.mjs puts the glue code of loft-worker. It defines `wasm_bindgen`, and the wasm
// defines `readPush`: the bytes of a push in, `{ title, text }` or null out.
let reader;
async function read(data) {
  const payload = new Uint8Array(await data.arrayBuffer());
  reader ??= (async () => {
    const file = await caches.match('__WORKER__') ?? await fetch('__WORKER__');
    await wasm_bindgen({ module_or_path: await file.arrayBuffer() });
  })();
  await reader;
  return readPush(payload);
}
// Something must show each time: browsers take the permission away from silent pages.
addEventListener('push', (event) => event.waitUntil((async () => {
  const slow = new Promise((resolve) => setTimeout(resolve, 5000, null));
  const notice = event.data ? await Promise.race([read(event.data), slow]).catch((error) => {
    console.warn('could not open a push:', error);
    return null;
  }) : null;
  const { title, text } = notice ?? { title: 'loft', text: 'New message' };
  await registration.showNotification(title, { body: text, icon: '/icon-192.png', tag: title, renotify: true });
  for (const client of await clients.matchAll({ type: 'window' })) client.postMessage('wake');
})()));
addEventListener('notificationclick', (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const [open] = await clients.matchAll({ type: 'window' });
    await (open ? open.focus() : clients.openWindow('/'));
  })());
});

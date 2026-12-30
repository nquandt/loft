// The server puts store.js in front of this file: Safari loads a worker's imports without the login cookie.
const CACHE = 'trial-2';
const FILES = ['/', '/app.js', '/store.js', '/icon.png'];
addEventListener('install', (e) => { skipWaiting(); e.waitUntil(caches.open(CACHE).then((c) => c.addAll(FILES))); });
addEventListener('activate', (e) => e.waitUntil(clients.claim()));
addEventListener('fetch', (e) => {
  if (e.request.method !== 'GET' || new URL(e.request.url).pathname.startsWith('/api/')) return;
  e.respondWith(fetch(e.request).catch(() => caches.match(e.request, { ignoreSearch: true })).then((r) => r ?? Response.error()));
});
addEventListener('push', (e) => e.waitUntil((async () => {
  let text = 'New message (could not open it)';
  let result = 'failed';
  try {
    const { iv, data } = e.data.json();
    const clear = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: from64(iv) }, await get('roomKey'), from64(data));
    text = new TextDecoder().decode(clear);
    result = 'opened';
  } catch (error) { result = String(error); }
  let shown = 'yes';
  await registration.showNotification('Kim', { body: text, icon: '/icon.png' }).catch((error) => { shown = String(error); });
  const open = await clients.matchAll({ type: 'window' });
  await set('lastPush', { at: Date.now(), result, shown, appWas: open.length ? open[0].visibilityState : 'closed' });
})()));
addEventListener('notificationclick', (e) => { e.notification.close(); e.waitUntil(clients.openWindow('/')); });

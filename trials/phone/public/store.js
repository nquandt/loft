// Used by the page and the service worker. Keys are stored so that they can be used but not exported.
const open = () => new Promise((ok, no) => {
  const r = indexedDB.open('trial', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('kv');
  r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error);
});
export async function get(key) {
  const db = await open();
  return new Promise((ok, no) => { const r = db.transaction('kv').objectStore('kv').get(key); r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
}
export async function set(key, value) {
  const db = await open();
  return new Promise((ok, no) => { const t = db.transaction('kv', 'readwrite'); t.objectStore('kv').put(value, key); t.oncomplete = () => ok(); t.onerror = () => no(t.error); });
}
export const to64 = (b) => btoa(String.fromCharCode(...new Uint8Array(b))).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
export const from64 = (s) => Uint8Array.from(atob(s.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));

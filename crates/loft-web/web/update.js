// Brings a new version of loft to a page that is open. An iPhone resumes a home-screen app from
// memory for days, and browsers look for a new service worker only when a page loads. So this
// looks by itself: at the start, on each return to the front, and every 30 minutes.

// What to do about a new version. Without the page, so that a test can run it.
// - wait: its service worker still installs, and a reload could bring the old page back.
// - tell: the person is doing something, or a reload was tried and did not help.
export function decide({ newer, settled, tried, hidden, untouched, safe }) {
  if (!newer) return 'nothing';
  if (!settled) return 'wait';
  return !tried && safe && (hidden || untouched) ? 'reload' : 'tell';
}

// `safe` says if a reload loses nothing, such as a draft. `tell` shows or hides the notice.
export function keepUpdated({ build, registered, safe, tell }) {
  let registration, latest = build, untouched = true, looking;
  const key = 'update';
  const attempt = () => `${build} to ${latest}`;
  const reload = () => {
    try { sessionStorage.setItem(key, attempt()); } catch {}
    location.reload();
  };
  const tried = () => { try { return sessionStorage.getItem(key) === attempt(); } catch { return true; } };
  const act = () => {
    const next = decide({
      newer: latest !== build,
      settled: !registration?.installing && !registration?.waiting,
      tried: tried(),
      hidden: document.visibilityState === 'hidden',
      untouched,
      safe: safe(),
    });
    if (next === 'reload') reload(); else tell(next === 'tell' ? reload : null);
  };
  // A login page or an error says nothing about versions.
  const ask = async () => {
    const response = await fetch('version.json', { cache: 'no-store', redirect: 'manual' });
    const found = response.ok ? (await response.json()).version : null;
    if (typeof found === 'string' && found) latest = found;
  };
  const look = () => looking ??= Promise.allSettled([registration?.update(), ask()])
    .then(act).finally(() => { looking = null; });

  for (const name of ['pointerdown', 'keydown']) addEventListener(name, () => { untouched = false; }, { capture: true, passive: true });
  const front = () => { untouched = true; look(); };
  document.addEventListener('visibilitychange', () => document.visibilityState === 'visible' ? front() : act());
  addEventListener('pageshow', (event) => { if (event.persisted) front(); });
  setInterval(() => { if (document.visibilityState === 'visible') look(); }, 30 * 60_000);
  navigator.serviceWorker?.addEventListener('controllerchange', look);
  registered.then((found) => {
    registration = found;
    const watch = () => found?.installing?.addEventListener('statechange', act);
    watch();
    found?.addEventListener('updatefound', watch);
  }).finally(look);
}

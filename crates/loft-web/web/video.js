// The pictures of a call: a small card over the app that one can drag, or the whole screen.
// Nothing in the app moves for them.

const icon = (path) => `<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${path}"/></svg>`;
const MIC = 'M12 3a3 3 0 013 3v5a3 3 0 01-6 0V6a3 3 0 013-3zM5.500 11a6.500 6.500 0 0013 0M12 17.500V21';
const CAMERA = 'M5 6.500h8a2.500 2.500 0 012.500 2.500v6a2.500 2.500 0 01-2.500 2.500H5A2.500 2.500 0 012.500 15V9A2.500 2.500 0 015 6.500zM15.500 10.500l6-3v9l-6-3';
const ICONS = {
  small: icon('M5 9l7 7 7-7'),
  mic: icon(MIC),
  micOff: icon(`${MIC}M4 4l16 16`),
  camera: icon(CAMERA),
  flip: icon('M4 11a8 8 0 0114-4.500L20 9M20 4v5h-5M20 13a8 8 0 01-14 4.500L4 15M4 20v-5h5'),
  screen: icon('M5 4h14a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2V6a2 2 0 012-2zM8.500 20h7M12 16v4M12 13V7.500M9.500 9.500L12 7l2.500 2.500'),
  numbers: icon('M5 20v-6M12 20V4M19 20v-10'),
  end: icon('M3 14.500c5-5.300 13-5.300 18 0l-2.600 2.700-3.700-1.600v-2.700a9.500 9.500 0 00-5.400 0v2.700l-3.700 1.600z'),
};
const STYLE = `
  #pictures { position: fixed; z-index: 3; overflow: hidden; background: #000; color: #fff; font: 500 14px/1.4 system-ui, sans-serif; touch-action: none; user-select: none; -webkit-user-select: none; outline: 0; }
  #pictures[hidden], #pictures [hidden] { display: none; }
  #pictures video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; pointer-events: none; }
  #pictures.small { border-radius: 16px; box-shadow: 0 0 0 1px #ffffff24, 0 12px 36px #0008; }
  #pictures.large { inset: 0; }
  #pictures .fill { object-fit: cover; }
  #pictures .mirror { transform: scaleX(-1); }
  #pictures video.corner { inset: 8px 8px auto auto; width: 30%; height: auto; border-radius: 8px; box-shadow: 0 0 0 1px #ffffff50, 0 2px 10px #0006; }
  #pictures.small.paused video.corner { display: none; }
  #pictures.large video.corner { inset: calc(14px + env(safe-area-inset-top)) 14px auto auto; width: clamp(96px, 18vw, 220px); border-radius: 14px; }
  #pictures p { position: absolute; inset: 0; margin: auto; width: fit-content; height: fit-content; max-width: 86%; padding: 8px 12px; border-radius: 12px; background: #000a; text-align: center; text-wrap: balance; }
  #pictures button { display: grid; place-content: center; border: 0; background: #2A2C31E0; color: #fff; cursor: pointer; }
  #pictures button:focus-visible { outline: 2px solid #FF9A6C; outline-offset: 2px; }
  #pictures .grow { position: absolute; inset: 0; width: 100%; height: 100%; background: none; }
  #pictures .grow:focus-visible { outline-offset: -4px; border-radius: 16px; }
  #pictures.small nav, #pictures.quiet nav, #pictures.large .grow { display: none; }
  #pictures nav { position: absolute; inset: auto 0 calc(22px + env(safe-area-inset-bottom)); display: flex; justify-content: center; gap: 8px; pointer-events: none; }
  #pictures nav button { width: min(52px, 14vw); height: min(52px, 14vw); border-radius: 50%; pointer-events: auto; }
  #pictures nav button[aria-pressed=true] { background: #ECEDF0; color: #0C0D0F; }
  #pictures nav .end { background: #C9362C; }
  #numbers { position: fixed; inset: calc(136px + env(safe-area-inset-top)) 12px auto auto; z-index: 3; padding: 5px 10px; border-radius: 11px; background: #17181BE6; color: #ECEDF0; font: 500 12px/1.5 system-ui, sans-serif; font-variant-numeric: tabular-nums; white-space: pre; pointer-events: none; }
  #numbers::first-line { font-weight: 600; }
  #numbers[hidden] { display: none; }
  #numbers.good::first-line { color: #5CD08A; }
  #numbers.fair::first-line { color: #F2C14E; }
  #numbers.poor::first-line { color: #FF7B6E; }
  #pictures #numbers { position: absolute; inset: auto auto 6px 6px; padding: 2px 7px; font-size: 11px; border-radius: 8px; }
  #pictures.large #numbers { inset: auto auto calc(88px + env(safe-area-inset-bottom)) 14px; padding: 8px 12px; font-size: 13px; border-radius: 12px; }
  #trouble { position: fixed; inset: calc(12px + env(safe-area-inset-top)) 12px auto; z-index: 5; width: fit-content; max-width: 480px; margin: auto; padding: 10px 16px; border-radius: 14px; background: #2A2C31; color: #fff; font: 500 14px/1.4 system-ui, sans-serif; text-align: center; text-wrap: balance; box-shadow: 0 8px 28px #0006; }`;
const EDGE = 12;

/** `act` gets the name of a button and what it should become. */
export function createPictures({ act, touch, canShareScreen, measure, numbersOn }) {
  const make = (tag, props = {}) => Object.assign(document.createElement(tag), props);
  const box = make('section', { id: 'pictures', className: 'small', hidden: true, tabIndex: -1 });
  box.setAttribute('aria-label', 'Video');
  const [theirs, mine] = [0, 1].map(() => make('video', { muted: true, playsInline: true, autoplay: true }));
  const note = make('p', { hidden: true });
  note.setAttribute('role', 'status');
  const grow = make('button', { className: 'grow', title: '' });
  grow.setAttribute('aria-label', 'Make the video large');
  const bar = make('nav');
  const buttons = {};
  let now = null, large = false, before = null;
  let spot = { right: true, y: 136 };
  let zoom = { by: 1, x: 0, y: 0 };

  function button(name, press) {
    const it = buttons[name] = make('button', { type: 'button', className: name });
    it.onclick = press;
    bar.append(it);
  }
  button('small', () => size(false));
  button('mute', () => act('mute', !now.muted));
  button('camera', () => act('camera', !now.camera));
  button('flip', () => act('flip'));
  button('screen', () => act('screen', !now.screen));
  button('numbers', () => act('numbers', !counting));
  button('end', () => act('hangUp'));
  function paint(name, picture, label, on, there = true) {
    const it = buttons[name];
    if (it.shows !== picture) { it.innerHTML = ICONS[picture]; it.shows = picture; }
    it.setAttribute('aria-label', label);
    it.title = label;
    if (on !== undefined) it.setAttribute('aria-pressed', on);
    it.hidden = !there;
  }

  box.append(theirs, mine, note, grow, bar);
  document.head.append(make('style', { textContent: STYLE }));
  document.body.append(box);

  // How good the connection is, for whoever wants to know.
  const table = make('div', { id: 'numbers', hidden: true });
  document.body.append(table);
  let counting = numbersOn, timer = null, last = null;
  function count() {
    const on = counting && now?.phase === 'talking';
    if (on === !!timer) return;
    clearInterval(timer);
    timer = on ? setInterval(look, 1000) : null;
    last = null;
    if (on) look(); else table.hidden = true;
  }
  async function look() {
    const numbers = await measure().catch(() => null);
    if (!timer) return;
    last = numbers;
    write();
  }
  function write() {
    table.hidden = !last;
    if (!last) return;
    const place = box.hidden ? document.body : box;
    if (table.parentNode !== place) place.append(table);
    const { grade, short, long } = describeNumbers(last);
    table.className = grade;
    table.textContent = large ? long : short;
  }

  const main = () => (now?.theirs === 'none' ? mine : theirs);
  const area = () => ({ width: document.documentElement.clientWidth, height: document.documentElement.clientHeight });

  function size(to) {
    if (large === to) return;
    large = to;
    zoom = { by: 1, x: 0, y: 0 };
    box.classList.remove('large', 'small', 'quiet');
    box.classList.add(large ? 'large' : 'small');
    if (large) {
      before = document.activeElement;
      box.focus();
    } else {
      before?.focus?.({ preventScroll: true });
      before = null;
    }
    layout();
    write();
  }

  function layout() {
    if (box.hidden) return;
    const picture = main();
    const [w, h] = [picture.videoWidth || 4, picture.videoHeight || 3];
    const { width, height } = area();
    for (const video of [theirs, mine]) video.classList.toggle('corner', video !== picture);
    mine.classList.toggle('mirror', !!now?.front);
    // A camera may lose its edges to fill a screen of about the same shape. A shared screen may not.
    const camera = picture === mine || now?.theirs === 'camera';
    theirs.classList.toggle('fill', camera && (w > h) === (width > height));
    mine.classList.toggle('fill', picture === mine && (w > h) === (width > height));
    theirs.style.transform = large && zoom.by > 1 ? `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.by})` : '';
    if (large) { box.style.cssText = ''; return; }
    // About the same surface for every shape.
    const most = Math.min(width * 0.62, 340), side = Math.sqrt(w / h);
    const wide = Math.min(most, (touch ? 170 : 250) * side), high = wide * h / w;
    spot.y = Math.max(EDGE + 48, Math.min(spot.y, height - high - EDGE - 60));
    const x = spot.right ? width - wide - EDGE : EDGE;
    box.style.cssText = `left:${x}px;top:${spot.y}px;width:${wide}px;height:${high}px`;
  }

  // Dragging and tapping the card. Large: a tap hides the buttons, two fingers make it larger.
  const fingers = new Map();
  let moved = false, from = null;
  box.addEventListener('pointerdown', (event) => {
    if (event.target.closest('nav')) return;
    box.setPointerCapture(event.pointerId);
    fingers.set(event.pointerId, [event.clientX, event.clientY]);
    if (fingers.size === 1) moved = false;
    begin();
  });
  function begin() {
    const all = [...fingers.values()];
    const card = box.getBoundingClientRect();
    from = { all, zoom: { ...zoom }, left: card.left, top: card.top };
  }
  const middle = (all) => [0, 1].map((i) => all.reduce((sum, it) => sum + it[i], 0) / all.length);
  const apart = (all) => (all.length > 1 ? Math.hypot(all[0][0] - all[1][0], all[0][1] - all[1][1]) : 1);
  box.addEventListener('pointermove', (event) => {
    if (!fingers.has(event.pointerId)) return;
    fingers.set(event.pointerId, [event.clientX, event.clientY]);
    const all = [...fingers.values()], [a, b] = [middle(from.all), middle(all)];
    const [dx, dy] = [b[0] - a[0], b[1] - a[1]];
    if (Math.hypot(dx, dy) > 8 || all.length > 1) moved = true;
    if (!moved) return;
    if (!large) {
      box.style.left = `${from.left + dx}px`;
      box.style.top = `${from.top + dy}px`;
      return;
    }
    if (main() !== theirs) return;
    zoomTo(from.zoom.by * apart(all) / apart(from.all), a, from.zoom, dx, dy);
  });
  /** The point under the fingers stays under them. */
  function zoomTo(by, [px, py], old, dx = 0, dy = 0) {
    const { width, height } = area();
    by = Math.max(1, Math.min(6, by));
    const keep = (at, size, shift) => (at - size / 2) - ((at - size / 2) - shift) * by / old.by;
    const inside = (value, size) => Math.max(-size * (by - 1) / 2, Math.min(size * (by - 1) / 2, value));
    zoom = { by, x: inside(keep(px, width, old.x) + dx, width), y: inside(keep(py, height, old.y) + dy, height) };
    layout();
  }
  function up(event) {
    if (!fingers.delete(event.pointerId)) return;
    if (fingers.size) return begin();
    if (large) {
      if (!moved && event.type === 'pointerup') box.classList.toggle('quiet');
      return;
    }
    if (moved) {
      const card = box.getBoundingClientRect();
      spot = { right: card.left + card.width / 2 > area().width / 2, y: card.top };
      layout();
    } else if (event.type === 'pointerup') size(true);
  }
  box.addEventListener('pointerup', up);
  box.addEventListener('pointercancel', up);
  box.addEventListener('wheel', (event) => {
    if (large && main() === theirs) zoomTo(zoom.by * Math.exp(-event.deltaY / 300), [event.clientX, event.clientY], zoom);
    event.preventDefault();
  }, { passive: false });
  // A click with the mouse was a tap already.
  grow.onclick = (event) => { if (event.detail === 0) size(true); };
  box.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && large) size(false);
  });
  // The app listens on the whole window. The keyboard stays with its text box.
  for (const name of ['mousedown', 'mouseup', 'click', 'touchstart', 'touchmove', 'touchend', 'pointerdown', 'pointermove', 'pointerup', 'wheel', 'keydown', 'keyup', 'contextmenu']) {
    box.addEventListener(name, (event) => event.stopPropagation());
  }
  box.addEventListener('mousedown', (event) => { if (!large) event.preventDefault(); });
  addEventListener('resize', layout);
  for (const video of [theirs, mine]) video.addEventListener('resize', layout);

  function put(video, stream) {
    video.hidden = !stream;
    if (video.srcObject === stream) return;
    video.srcObject = stream;
    if (stream) video.play().catch((error) => console.warn('picture:', error));
  }

  let gone;
  return {
    show(state, streams) {
      now = state;
      count();
      const see = { theirs: state.theirs === 'none' ? null : streams.theirs, mine: state.camera ? streams.mine : null };
      put(theirs, see.theirs);
      put(mine, see.mine);
      const any = !!(see.theirs || see.mine);
      if (!any && large) size(false);
      box.hidden = !any;
      write();
      if (!any) return;
      const paused = state.path !== 'direct';
      note.hidden = !paused;
      box.classList.toggle('paused', paused);
      if (paused) note.textContent = 'Paused until there is a direct connection';
      paint('small', 'small', 'Make the video small');
      paint('mute', state.muted ? 'micOff' : 'mic', state.muted ? 'Unmute' : 'Mute', state.muted);
      paint('camera', 'camera', state.camera ? 'Turn the camera off' : 'Turn the camera on', state.camera);
      paint('flip', 'flip', 'Use the other camera', undefined, touch && state.camera);
      paint('screen', 'screen', state.screen ? 'Stop sharing the screen' : 'Share the screen', state.screen, canShareScreen);
      paint('numbers', 'numbers', counting ? 'Hide the connection details' : 'Show the connection details', counting);
      paint('end', 'end', 'Hang up');
      layout();
    },
    numbers(on) {
      counting = on;
      count();
      if (now && !box.hidden) this.show(now, { theirs: theirs.srcObject, mine: mine.srcObject });
    },
    trouble(text) {
      clearTimeout(gone);
      document.getElementById('trouble')?.remove();
      const it = make('div', { id: 'trouble', textContent: text });
      it.setAttribute('role', 'alert');
      document.body.append(it);
      gone = setTimeout(() => it.remove(), 6000);
    },
  };
}

const known = (value) => Number.isFinite(value);
const ms = (value) => `${Math.round(value)} ms`;
const mbit = (rate) => (rate < 1e6 ? `${Math.round(rate / 1e3)} kbit/s` : `${(rate / 1e6).toFixed(1)} Mbit/s`);

/** In words. `short` is for the small card. What is not known is left out. */
export function describeNumbers({ path, trip, lost, delay, seeing, showing }) {
  // What is worst decides. More than this and people talk over each other, or miss words.
  const worst = (it, fair, poor) => (!known(it) ? 0 : it > poor ? 2 : it > fair ? 1 : 0);
  const slow = Math.max(worst(trip, 200, 400), worst(delay, 250, 500), worst(seeing?.delay, 300, 700));
  const gone = Math.max(worst(lost, 2, 6), worst(seeing?.lost, 2, 6));
  const nothing = ![trip, lost, delay].some(known);
  const grade = nothing ? 'unknown' : ['good', 'fair', 'poor'][Math.max(slow, gone)];
  const word = { unknown: 'Measuring', good: 'Good', fair: 'Fair', poor: 'Poor' }[grade];
  const picture = (name, it) => it && [
    `${name}  ${[it.width && `${it.width} × ${it.height}`, known(it.frames) && `${Math.round(it.frames)} fps`, known(it.rate) && mbit(it.rate)].filter(Boolean).join(' · ')}`,
    known(it.delay) && `  Delay  about ${ms(it.delay)}`,
    known(it.lost) && `  Lost  ${it.lost.toFixed(1)} %`,
    { cpu: '  Lowered: this device is busy', bandwidth: '  Lowered: slow connection' }[it.limit],
  ];
  const via = path === 'direct' ? 'Direct' : 'Relay';
  const frames = seeing?.frames ?? showing?.frames;
  const short = [word, known(trip) && ms(trip), known(frames) && `${Math.round(frames)} fps`].filter(Boolean).join(' · ');
  const long = [
    `${word} · ${via}`,
    known(trip) && `There and back  ${ms(trip)}`,
    known(delay) && `Sound delay  about ${ms(delay)}`,
    known(lost) && `Sound lost  ${lost.toFixed(1)} %`,
    ...picture('Their picture', seeing) ?? [],
    ...picture('Your picture', showing) ?? [],
  ].filter(Boolean).join('\n');
  return { grade, short, long };
}

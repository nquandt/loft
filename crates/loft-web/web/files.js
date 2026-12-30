// Files for the app: choosing them, small versions of pictures, and giving them to the system.
// The app (src/files.rs) names files and results by number.

const PREVIEW_SIDE = 360;
const PREVIEW_BYTES = 14 * 1024;

const later = (ms) => new Promise((_, reject) => { setTimeout(() => reject(new Error('it took too long')), ms); });

/** Runs `use` with an address for the blob that ends with it. */
async function withAddress(blob, use) {
  const url = URL.createObjectURL(blob);
  try { return await use(url); } finally { URL.revokeObjectURL(url); }
}

// Safari shows HEIC in an image element also where it does not make bitmaps of it.
async function decode(blob) {
  try {
    return await createImageBitmap(blob);
  } catch {
    return withAddress(blob, async (url) => {
      const image = new Image();
      image.src = url;
      await image.decode();
      return image;
    });
  }
}

/** One picture from near the start of a video. */
async function still(blob) {
  return withAddress(blob, async (url) => {
    const video = document.createElement('video');
    Object.assign(video, { muted: true, playsInline: true, preload: 'auto', src: url });
    const event = (name) => new Promise((resolve, reject) => {
      video.addEventListener(name, resolve, { once: true });
      video.addEventListener('error', () => reject(new Error('no video')), { once: true });
    });
    try {
      const loaded = event('loadeddata');
      video.load();
      await Promise.race([loaded, later(4000)]);
      const there = event('seeked');
      video.currentTime = Math.min(0.2, video.duration / 2 || 0);
      await Promise.race([there, later(2000)]);
      return draw(video, video.videoWidth, video.videoHeight, PREVIEW_SIDE);
    } finally {
      video.removeAttribute('src');
      video.load();
    }
  });
}

/** Draws it so that it fits into a square of `side`. */
function draw(source, width, height, side, back) {
  const scale = Math.min(1, side / Math.max(width, height));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  const context = canvas.getContext('2d', { willReadFrequently: true });
  if (back) {
    context.fillStyle = back;
    context.fillRect(0, 0, canvas.width, canvas.height);
  }
  context.imageSmoothingQuality = 'high';
  context.drawImage(source, 0, 0, canvas.width, canvas.height);
  return { canvas, width, height };
}

/** The real size of a picture or video, and a JPEG of a few KB. `null` if there is none. */
async function preview(file) {
  let drawn;
  try {
    if (file.type.startsWith('video/')) {
      drawn = await still(file);
    } else if (file.type.startsWith('image/') && !file.type.includes('svg')) {
      const image = await decode(file);
      drawn = draw(image, image.naturalWidth ?? image.width, image.naturalHeight ?? image.height, PREVIEW_SIDE, '#fff');
      image.close?.();
    }
  } catch (error) {
    console.warn('no preview:', error);
  }
  if (!drawn?.width || !drawn.height) return null;
  let { canvas } = drawn;
  for (const quality of [0.72, 0.5, 0.3, 0.12]) {
    const jpeg = await new Promise((resolve) => { canvas.toBlob(resolve, 'image/jpeg', quality); });
    if (jpeg && jpeg.size <= PREVIEW_BYTES) {
      return { width: drawn.width, height: drawn.height, jpeg: new Uint8Array(await jpeg.arrayBuffer()) };
    }
  }
  return { width: drawn.width, height: drawn.height, jpeg: new Uint8Array() };
}

// The type decides what a browser does with a file. None of these can run anything, and all others
// are only bytes.
const HARMLESS = /^(image\/(jpeg|png|gif|webp|heic|heif|avif|tiff|bmp)|video\/(mp4|quicktime|webm)|audio\/(mpeg|mp4|x-m4a|aac|wav|x-wav|ogg|flac)|application\/(pdf|zip)|text\/(plain|csv))$/;
const harmless = (type) => (HARMLESS.test(type) ? type : 'application/octet-stream');

/** `attach` gets the chosen files, `touch` says that the main pointer is a finger. */
export function createFiles({ attach, touch }) {
  const files = new Map();
  const held = new Map();
  let count = 0;

  // One after the other: several large photos at once are too much for a phone.
  let turn = Promise.resolve();
  function add(list) {
    for (const file of [...list].slice(0, 50)) {
      turn = turn.then(async () => {
        const picture = file.size < 80e6 || file.type.startsWith('video/') ? await preview(file) : null;
        files.set(++count, file);
        attach({ id: count, name: file.name || 'file', kind: file.type, size: file.size, ...picture });
      }).catch((error) => console.warn('not attached:', error));
    }
  }

  const input = document.createElement('input');
  Object.assign(input, { type: 'file', multiple: true, id: 'files', hidden: true, tabIndex: -1 });
  input.setAttribute('aria-hidden', 'true');
  input.addEventListener('change', () => {
    add(input.files);
    // The same file can be chosen again.
    input.value = '';
  });
  document.body.append(input);

  // Before the app, which knows only text, sees them.
  addEventListener('paste', (event) => {
    const pasted = event.clipboardData?.files;
    if (!pasted?.length) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    add([...pasted].map((file) => (file.name === 'image.png' ? new File([file], 'Pasted picture.png', { type: file.type }) : file)));
  }, true);
  const brings = (event) => event.dataTransfer?.types.includes('Files');
  let over;
  const drag = (on) => { clearTimeout(over); document.documentElement.classList.toggle('drop', on); };
  addEventListener('dragover', (event) => {
    if (!brings(event)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    event.dataTransfer.dropEffect = 'copy';
    drag(true);
    // A drag that leaves the window does not always say so.
    over = setTimeout(() => drag(false), 300);
  }, true);
  addEventListener('drop', (event) => {
    if (!brings(event)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    drag(false);
    add(event.dataTransfer.files);
  }, true);

  function download(file) {
    const link = document.createElement('a');
    link.href = URL.createObjectURL(file);
    link.download = file.name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
    return 'done';
  }

  return {
    // Runs inside a tap: browsers open the picker only then.
    pick() { input.click(); },
    async read({ id, from, length }) {
      // From now on this device keeps files. The browser should not throw them away.
      if (from === 0) navigator.storage?.persist?.().catch(() => {});
      return new Uint8Array(await files.get(id).slice(from, from + length).arrayBuffer());
    },
    forget(id) { files.delete(id); },

    hold({ name, kind }) {
      held.set(++count, { name, type: harmless(kind), parts: [], size: 0 });
      return count;
    },
    add({ id, bytes }) {
      const file = held.get(id);
      file.parts.push(bytes);
      file.size += bytes.length;
      // The browser can put a blob on the disk, and arrays only in memory.
      if (file.size > 4e6) Object.assign(file, { parts: [new Blob(file.parts)], size: 0 });
    },
    async picture({ id, side }) {
      const { parts, type } = held.get(id);
      const image = await decode(new Blob(parts, { type }));
      const { canvas } = draw(image, image.naturalWidth ?? image.width, image.naturalHeight ?? image.height, side);
      image.close?.();
      const { width, height } = canvas;
      return { width, height, pixels: new Uint8Array(canvas.getContext('2d').getImageData(0, 0, width, height).data.buffer) };
    },
    async save(id) {
      const { parts, type, name } = held.get(id);
      const file = new File(parts, name, { type });
      if (!touch || !navigator.canShare?.({ files: [file] })) return download(file);
      try {
        await navigator.share({ files: [file] });
        return 'done';
      } catch (error) {
        if (error.name === 'AbortError') return 'done';
        return error.name === 'NotAllowedError' ? 'again' : download(file);
      }
    },
    drop(id) { held.delete(id); },
  };
}

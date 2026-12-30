// The camera over the app, until it sees a QR code. Everything is read on this device.

const STYLE = `
  #camera { position: fixed; inset: 0; z-index: 4; overflow: hidden; outline: 0; background: #000; color: #fff; font: 16px/1.4 system-ui, sans-serif; text-align: center; }
  #camera video { width: 100%; height: 100%; object-fit: cover; }
  #camera i { position: absolute; inset: 0; margin: auto; width: min(70vw, 45vh); aspect-ratio: 1; border-radius: 22px; box-shadow: 0 0 0 200vmax #0009, inset 0 0 0 3px #fffc; }
  #camera p { position: absolute; inset: calc(24px + env(safe-area-inset-top)) 24px auto; max-width: 480px; margin: auto; font-weight: 500; text-wrap: balance; }
  #camera button { position: absolute; inset: auto 24px calc(28px + env(safe-area-inset-bottom)); max-width: 320px; height: 50px; margin: auto; border: 0; border-radius: 25px; background: #ECEDF0; color: #0C0D0F; font: 500 16px system-ui, sans-serif; }`;

// The browser's own reader if it has one that knows QR codes, else a small one of ours.
async function reader() {
  try {
    if ((await globalThis.BarcodeDetector?.getSupportedFormats())?.includes('qr_code')) {
      const detector = new BarcodeDetector({ formats: ['qr_code'] });
      return async (video) => (await detector.detect(video))[0]?.rawValue;
    }
  } catch { /* ours */ }
  const { default: init } = await import('./scan.js');
  await init({ module_or_path: 'scan_bg.wasm' });
  const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
  return async (video) => {
    // The middle of the picture. More pixels make it slower and not better.
    const side = Math.min(video.videoWidth, video.videoHeight), size = Math.min(side, 800);
    if (!side) return null;
    Object.assign(context.canvas, { width: size, height: size });
    context.drawImage(video, (video.videoWidth - side) / 2, (video.videoHeight - side) / 2, side, side, 0, 0, size, size);
    const { data } = context.getImageData(0, 0, size, size);
    const grey = new Uint8Array(size * size);
    for (let at = 0; at < grey.length; at += 1) grey[at] = (data[4 * at] * 77 + data[4 * at + 1] * 150 + data[4 * at + 2] * 29) >> 8;
    return readCode(grey, size, size);
  };
}

function explain(error) {
  if (error?.name === 'NotAllowedError') return 'loft may not use the camera. Allow it in the settings of this device, or go back and paste the link.';
  if (['NotFoundError', 'OverconstrainedError'].includes(error?.name)) return 'There is no camera here. Go back and paste the link.';
  console.warn('camera:', error);
  return 'The camera does not work now. Go back and paste the link.';
}

// The text of the first code, or null if the person went back.
export async function scan() {
  if (document.getElementById('camera')) return null;
  const box = document.createElement('div');
  box.id = 'camera';
  box.tabIndex = -1; // for Escape
  box.setAttribute('role', 'dialog');
  box.setAttribute('aria-label', 'Scan a code');
  const [style, video, frame, text, back] = ['style', 'video', 'i', 'p', 'button'].map((name) => document.createElement(name));
  style.textContent = STYLE;
  Object.assign(video, { muted: true, playsInline: true });
  text.textContent = 'Point the camera at the code on your other device.';
  text.setAttribute('role', 'status');
  back.textContent = 'Cancel';
  box.append(style, video, frame, text, back);
  let open = true, stream;
  const closed = new Promise((resolve) => {
    back.onclick = () => resolve(null);
    box.onkeydown = ({ key }) => { if (key === 'Escape') resolve(null); };
  });
  document.body.append(box);
  box.focus();
  const seen = (async () => {
    try {
      const camera = navigator.mediaDevices.getUserMedia({ audio: false, video: { facingMode: 'environment', width: { ideal: 1280 }, height: { ideal: 720 } } });
      const reading = reader();
      reading.catch(() => {}); // told below
      stream = await camera;
      if (!open) return null;
      video.srcObject = stream;
      await video.play();
      const read = await reading;
      while (open) {
        const code = await read(video).catch(() => null);
        if (code) return code;
        await new Promise((resolve) => setTimeout(resolve, 120));
      }
    } catch (error) {
      frame.remove();
      text.textContent = explain(error);
    }
    return closed;
  })();
  try {
    return await Promise.race([closed, seen]);
  } finally {
    open = false;
    box.remove();
    // Also a camera that opens only after the person went back.
    seen.finally(() => stream?.getTracks().forEach((track) => track.stop()));
    stream?.getTracks().forEach((track) => track.stop());
  }
}

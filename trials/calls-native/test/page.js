// Runs in the page before a call. It gives the page a microphone, a camera and a screen that are
// not real, and measures what arrives.
window.arrange = async ({ feed }) => {
  const page = window.page;
  await page.ready;
  page.sent = []; page.heard = []; page.pictures = [];

  // Sound.
  if (feed) {
    // WebKit: nothing here may play, so the tone comes from the native program (feed.rs).
    delete globalThis.AudioEncoder; // no relay, because it plays
    const RealAudio = window.Audio;
    window.Audio = function () {
      const element = new RealAudio();
      element.play = async () => {};
      return element;
    };
    window.Audio.prototype = RealAudio.prototype;
    const pc = new RTCPeerConnection();
    const back = pc.addTransceiver('audio');
    const tone = new Promise((done) => (pc.ontrack = ({ track }) => done(track)));
    await pc.setLocalDescription();
    while (pc.iceGatheringState !== 'complete') await new Promise((done) => (pc.onicegatheringstatechange = done));
    const answer = await fetch('/feed', { method: 'POST', body: pc.localDescription.sdp });
    await pc.setRemoteDescription({ type: 'answer', sdp: await answer.text() });
    const track = await tone;
    page.microphone = async () => new MediaStream([track.clone()]);
    page.listen = () => back.sender.replaceTrack(page.call.heard().getAudioTracks()[0]);
    page.feed = pc;
  } else {
    const context = new AudioContext();
    const code = `
      registerProcessor('probe', class extends AudioWorkletProcessor {
        position = 0; quiet = 0; block = [];
        process([[heard]], [[out]]) {
          for (let i = 0; i < out.length; i++, this.position++) {
            const at = this.position % sampleRate;
            if (at === 0) this.port.postMessage({ sent: Date.now() });
            out[i] = at < sampleRate / 10 ? 0.3 * Math.sin(2 * Math.PI * 1000 * at / sampleRate) : 0;
          }
          for (const sample of heard ?? new Float32Array(out.length)) this.block.push(sample);
          const size = Math.round(sampleRate / 100);
          while (this.block.length >= size) this.hear(this.block.splice(0, size));
          return true;
        }
        hear(samples) {
          let re = 0, im = 0;
          samples.forEach((sample, n) => {
            const angle = 2 * Math.PI * 600 * n / sampleRate;
            re += sample * Math.cos(angle); im += sample * Math.sin(angle);
          });
          const loud = 2 * Math.hypot(re, im) / samples.length > 0.05;
          if (loud && this.quiet > 30) this.port.postMessage({ heard: Date.now() });
          this.quiet = loud ? 0 : this.quiet + 1;
        }
      });`;
    await context.audioWorklet.addModule(URL.createObjectURL(new Blob([code], { type: 'text/javascript' })));
    const probe = new AudioWorkletNode(context, 'probe');
    probe.port.onmessage = ({ data }) => { for (const [name, time] of Object.entries(data)) page[name].push(time); };
    const out = context.createMediaStreamDestination();
    probe.connect(out);
    probe.connect(new GainNode(context, { gain: 0 })).connect(context.destination);
    await context.resume();
    page.microphone = async () => out.stream.clone();
    let source = null, hears = null;
    page.listen = () => {
      const stream = page.call.heard();
      if (!stream || stream === hears) return;
      source?.disconnect();
      hears = stream;
      source = context.createMediaStreamSource(stream);
      source.connect(probe);
    };
    setInterval(() => page.listen(), 200); // the relay has another stream
  }

  // Pictures, with the time in 40 squares. picture.rs has the same.
  const SQUARES = 40;
  const check = (time) => [24, 16, 8, 0].map((by) => (time >>> by) & 255)
    .reduce((sum, it) => (sum ^ ((it << 3 | it >> 5) & 255) ^ ((sum << 1 | sum >> 7) & 255)) & 255, 0x5a);
  const bits = (time) => [...time.toString(2).padStart(32, '0'), ...check(time).toString(2).padStart(8, '0')];
  const start = (screen) => {
    const [width, height] = screen ? [1920, 1080] : [1280, 720];
    const make = (h) => Object.assign(document.createElement('canvas'), { width, height: h });
    const canvas = make(height), long = make(height * 3);
    canvas.style = 'position:fixed;width:4px;right:0;top:0';
    document.body.append(canvas);
    const to = canvas.getContext('2d', { alpha: false }), draw = long.getContext('2d', { alpha: false });
    if (screen) {
      draw.fillStyle = '#17181b'; draw.fillRect(0, 0, width, height * 3);
      draw.font = '14px monospace'; draw.fillStyle = '#d5d6da';
      for (let y = 16; y < height * 3; y += 18) {
        draw.fillText(Array.from({ length: 40 }, (_, i) => Math.abs(Math.sin(y * 99 + i) * 1e9 | 0).toString(36)).join(' '), 8, y);
      }
    } else {
      const picture = draw.createImageData(width, height * 3);
      for (let i = 0; i < picture.data.length; i += 4) {
        const at = i / 4, x = at % width, y = at / width | 0;
        const light = 118 + 28 * (Math.sin(x / 90) + Math.cos(y / 70) + Math.sin(x * y / 40000)) + Math.random() * 5;
        picture.data.set([light, light, light + 10, 255], i);
      }
      draw.putImageData(picture, 0, 0);
    }
    let n = 0;
    const paint = () => {
      if (page.freeze) return;
      const moved = Math.floor(n / 120) * 60 + Math.min(n % 120, 60);
      const [x, y] = screen ? [0, moved * 6 % (height * 2)] : [n * 3 % 300, n * 2 % (height * 2)];
      to.drawImage(long, 0, y, width, height, -x, 0, width, height);
      const side = width / SQUARES;
      bits(Date.now() % 2 ** 32).forEach((bit, i) => { to.fillStyle = bit === '1' ? '#fff' : '#000'; to.fillRect(i * side, 0, side, side); });
      n++;
    };
    paint();
    const timer = setInterval(paint, 1000 / 30);
    const stream = canvas.captureStream(30);
    const [track] = stream.getVideoTracks();
    const stop = track.stop.bind(track);
    track.stop = () => { clearInterval(timer); canvas.remove(); stop(); };
    page.painted = () => n;
    return stream;
  };
  page.pretend = start;

  // What arrives.
  const video = document.querySelector('#theirs');
  const small = document.createElement('canvas');
  const look = small.getContext('2d', { willReadFrequently: true });
  small.width = SQUARES * 4; small.height = 1;
  const seen = () => {
    video.requestVideoFrameCallback(seen);
    const { videoWidth: width } = video;
    if (!width) return;
    // One row of pixels through the middle of the squares.
    look.drawImage(video, 0, width / SQUARES / 2 | 0, width, 1, 0, 0, SQUARES * 4, 1);
    const { data } = look.getImageData(0, 0, SQUARES * 4, 1);
    const text = Array.from({ length: SQUARES }, (_, i) => (data[(i * 4 + 2) * 4] > 128 ? '1' : '0')).join('');
    const time = parseInt(text.slice(0, 32), 2), now = Date.now();
    page.pictures.push([now, check(time) === parseInt(text.slice(32), 2) ? (now % 2 ** 32) - time : null, width]);
  };
  video.requestVideoFrameCallback(seen);

  page.stats = async () => {
    const all = [...(await page.pc.getStats()).values()];
    const find = (type, kind) => all.find((it) => it.type === type && it.kind === kind);
    const codec = (it) => all.find((c) => c.id === it?.codecId)?.mimeType;
    const inn = find('inbound-rtp', 'video'), out = find('outbound-rtp', 'video'), ear = find('inbound-rtp', 'audio');
    return {
      seeing: inn && { codec: codec(inn), decoder: inn.decoderImplementation, frames: inn.framesDecoded, bytes: inn.bytesReceived, width: inn.frameWidth, height: inn.frameHeight, freezes: inn.freezeCount, dropped: inn.framesDropped },
      showing: out && { codec: codec(out), encoder: out.encoderImplementation, frames: out.framesEncoded, bytes: out.bytesSent, width: out.frameWidth, height: out.frameHeight, limit: out.qualityLimitationReason, time: out.totalEncodeTime },
      hearing: ear && { packets: ear.packetsReceived, lost: ear.packetsLost, concealed: ear.concealedSamples, samples: ear.totalSamplesReceived, energy: ear.totalAudioEnergy },
    };
  };
};
// On the prototype: WebKit forgets what is set on `navigator.mediaDevices` itself, and then the
// page would ask for the real camera.
MediaDevices.prototype.getUserMedia = async () => window.page.pretend(false);
MediaDevices.prototype.getDisplayMedia = async () => window.page.pretend(true);
{
  // As if the browser could not send AV1.
  const { getParameters, setParameters } = RTCRtpSender.prototype;
  const whole = new WeakMap();
  RTCRtpSender.prototype.getParameters = function () {
    const how = getParameters.call(this);
    if (!window.page?.noAv1) return how;
    const less = { ...how, codecs: how.codecs?.filter((it) => !/av1/i.test(it.mimeType)) };
    whole.set(less, how.codecs);
    return less;
  };
  RTCRtpSender.prototype.setParameters = function (how) {
    return setParameters.call(this, whole.has(how) ? { ...how, codecs: whole.get(how) } : how);
  };
}
// The call keeps its connection to itself, so this looks over its shoulder.
{
  const Real = window.RTCPeerConnection;
  window.RTCPeerConnection = class extends Real {
    constructor(...args) { super(...args); if (window.page?.microphone) window.page.pc = this; }
  };
}

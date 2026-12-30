// Runs on the audio thread of the browser. It makes a burst of 100 ms at the start of each
// second, and hears the bursts of the desktop. Date.now() is the clock that both programs share.
const MAKE = 1000;
const HEAR = 600;

registerProcessor("probe", class extends AudioWorkletProcessor {
  position = 0;
  muted = false;
  quiet = 0;
  block = [];

  constructor() {
    super();
    this.port.onmessage = ({ data }) => (this.muted = data);
  }

  process([[heard]], [[out]]) {
    for (let i = 0; i < out.length; i++, this.position++) {
      const at = this.position % sampleRate;
      if (at === 0) this.port.postMessage({ sent: Date.now() });
      const on = !this.muted && at < sampleRate / 10;
      out[i] = on ? 0.3 * Math.sin((2 * Math.PI * MAKE * this.position) / sampleRate) : 0;
    }
    for (const sample of heard ?? new Float32Array(out.length)) this.block.push(sample);
    const size = Math.round(sampleRate / 100);
    while (this.block.length >= size) this.listen(this.block.splice(0, size));
    return true;
  }

  listen(samples) {
    let re = 0;
    let im = 0;
    samples.forEach((sample, n) => {
      const angle = (2 * Math.PI * HEAR * n) / sampleRate;
      re += sample * Math.cos(angle);
      im += sample * Math.sin(angle);
    });
    const loud = (2 * Math.hypot(re, im)) / samples.length > 0.05;
    if (loud && this.quiet > 30) this.port.postMessage({ heard: Date.now() });
    this.quiet = loud ? 0 : this.quiet + 1;
  }
});

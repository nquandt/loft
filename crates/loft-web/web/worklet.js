// Runs on the audio thread. 960 samples are 20 ms.
const FRAME = 960;

class Recorder extends AudioWorkletProcessor {
  frame = new Float32Array(FRAME);
  used = 0;
  process([input]) {
    // No channel means that the source is silent. The peer still needs frames, to know that we live.
    const samples = input[0] ?? new Float32Array(128);
    for (let from = 0; from < samples.length;) {
      const part = samples.subarray(from, from + FRAME - this.used);
      this.frame.set(part, this.used);
      this.used += part.length;
      from += part.length;
      if (this.used === FRAME) {
        this.port.postMessage(this.frame, [this.frame.buffer]);
        this.frame = new Float32Array(FRAME);
        this.used = 0;
      }
    }
    return true;
  }
}

/// Holds back a little sound, so that a late frame leaves no gap. After each gap it holds back
/// more, up to 300 ms. After ten quiet seconds it holds back less.
class Speaker extends AudioWorkletProcessor {
  waiting = [];
  size = 0;
  offset = 0;
  target = 3 * FRAME;
  playing = false;
  gaps = 0;
  skipped = 0;
  quiet = 0;
  constructor() {
    super();
    this.port.onmessage = ({ data }) => { this.waiting.push(data); this.size += data.length; };
  }
  process(_, [[output]]) {
    if (!this.playing && this.size >= this.target) this.playing = true;
    if (this.playing) {
      // After a stall everything comes at once. Without this the delay would stay.
      while (this.size > this.target + 4 * FRAME) this.drop();
      this.fill(output);
      this.quiet += output.length;
      if (this.quiet > 10 * sampleRate) {
        this.quiet = 0;
        this.target = Math.max(this.target - FRAME / 2, 2 * FRAME);
      }
    }
    if (currentFrame % (50 * 128) === 0) {
      const ms = (samples) => Math.round(samples / sampleRate * 1000);
      this.port.postMessage({ buffered: ms(this.size), target: ms(this.target), gaps: this.gaps, skipped: ms(this.skipped) });
    }
    return true;
  }
  fill(output) {
    for (let done = 0; done < output.length;) {
      const [first] = this.waiting;
      if (!first) {
        this.playing = false;
        this.gaps++;
        this.quiet = 0;
        this.target = Math.min(this.target + FRAME, 15 * FRAME);
        return;
      }
      const part = first.subarray(this.offset, this.offset + output.length - done);
      output.set(part, done);
      done += part.length;
      this.offset += part.length;
      this.size -= part.length;
      if (this.offset === first.length) { this.waiting.shift(); this.offset = 0; }
    }
  }
  drop() {
    const lost = this.waiting.shift().length - this.offset;
    this.offset = 0;
    this.size -= lost;
    this.skipped += lost;
  }
}

registerProcessor('recorder', Recorder);
registerProcessor('speaker', Speaker);

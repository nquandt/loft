// The voice without WebRTC: microphone → Opus → `sendPacket`, and `receive` → Opus → a stream.
// WebRTC brings a good jitter buffer and hides losses. This has a simple buffer (worklet.js).

const FORMAT = { codec: 'opus', sampleRate: 48_000, numberOfChannels: 1 };
const FRAME_US = 20_000;

/** Safari has it from version 26 on. */
export const relayAudioWorks = () => 'AudioEncoder' in globalThis && 'AudioDecoder' in globalThis && 'AudioWorkletNode' in globalThis;

export function createRelayAudio(mic, sendPacket) {
  const context = new AudioContext({ sampleRate: FORMAT.sampleRate, latencyHint: 'interactive' });
  const count = { sent: 0, received: 0, late: 0, missing: 0 };
  let sending = false;
  let closed = false;
  let recorded = 0;
  let newest = -1;
  let speaker = null;
  let buffer = {};

  const encoder = new AudioEncoder({
    output(chunk) {
      if (!sending) return;
      const packet = new Uint8Array(chunk.byteLength);
      chunk.copyTo(packet);
      count.sent++;
      sendPacket(packet);
    },
    error: (error) => console.error('encoder:', error),
  });
  encoder.configure({ ...FORMAT, bitrate: 24_000, opus: { frameDuration: FRAME_US, application: 'voip', signal: 'voice' } });

  const decoder = new AudioDecoder({
    output(sound) {
      const samples = new Float32Array(sound.numberOfFrames);
      sound.copyTo(samples, { planeIndex: 0, format: 'f32-planar' });
      sound.close();
      speaker?.port.postMessage(samples, [samples.buffer]);
    },
    error: (error) => console.error('decoder:', error),
  });
  decoder.configure(FORMAT);

  async function open() {
    await context.audioWorklet.addModule(new URL('worklet.js', import.meta.url));
    if (closed) return null;
    const recorder = new AudioWorkletNode(context, 'recorder', { numberOfOutputs: 0 });
    recorder.port.onmessage = ({ data }) => {
      // A few waiting frames mean that the device is too slow. Late voice is worth nothing.
      if (!sending || encoder.state !== 'configured' || encoder.encodeQueueSize > 5) return;
      const sound = new AudioData({
        format: 'f32-planar', sampleRate: FORMAT.sampleRate, numberOfChannels: 1,
        numberOfFrames: data.length, timestamp: recorded++ * FRAME_US, data,
      });
      encoder.encode(sound);
      sound.close();
    };
    context.createMediaStreamSource(mic).connect(recorder);

    speaker = new AudioWorkletNode(context, 'speaker', { numberOfInputs: 0, outputChannelCount: [1] });
    speaker.port.onmessage = ({ data }) => { buffer = data; };
    // To a stream and not to context.destination: iOS plays that one more quietly while the
    // microphone is on (WebKit bug 236219), and may stop it in the background.
    const output = context.createMediaStreamDestination();
    speaker.connect(output);
    context.resume();
    return output.stream;
  }

  return {
    /** The stream with the voice of the peer. */
    ready: open(),
    send(on) { sending = on; },
    /** False if the frame came too late. */
    receive(number, packet) {
      if (number <= newest) { count.late++; return false; }
      if (newest >= 0) count.missing += number - newest - 1;
      newest = number;
      count.received++;
      if (decoder.state === 'configured') decoder.decode(new EncodedAudioChunk({ type: 'key', timestamp: number * FRAME_US, data: packet }));
      return true;
    },
    stats: () => ({ ...count, ...buffer }),
    close() {
      closed = true;
      sending = false;
      for (const codec of [encoder, decoder]) if (codec.state !== 'closed') codec.close();
      context.close();
    },
  };
}

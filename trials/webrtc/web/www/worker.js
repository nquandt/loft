// Says what WebRTC a worker can use, and if iroh itself can run here.
import init, { Node } from "./pkg/web.js";

self.onmessage = async ({ data }) => {
  if (data.channel) {
    // A data channel that the page handed over.
    data.channel.onopen = () => self.postMessage({ channelState: data.channel.readyState });
    self.postMessage({ channelState: data.channel.readyState });
    return;
  }
  const result = { peerConnection: typeof RTCPeerConnection, dataChannel: typeof RTCDataChannel };
  try {
    await init();
    const node = await Node.connect(data.id, data.relay, [data.relay], []);
    result.message = JSON.parse(await node.message("from a worker"));
    await node.shutdown();
  } catch (error) {
    result.error = String(error);
  }
  self.postMessage(result);
};

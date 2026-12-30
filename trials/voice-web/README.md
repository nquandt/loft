# Trial: voice between two web apps

How should loft carry a one-to-one voice call between two web apps, above all on iPhones?

**Verdict: the browser's own WebRTC, and Opus over the iroh relay when there is no direct path.** Both work in Chromium and WebKit on one Mac. No server and no paid TURN service is needed. Not yet tried on a real iPhone or between two networks. One risk can hurt the product: an iPhone may take the microphone from a Home Screen app as soon as it locks (see below).

## How it works

`web/call.js` is the part to reuse. It has no dependencies and knows nothing about iroh or the page.

1. The caller sends `ring`. The other side shows it. No address is shared yet.
2. Whoever answers sends a WebRTC `offer`, the caller sends the `answer`, and both send `candidate`s. The SDP holds the DTLS fingerprint. In loft it comes over the authenticated iroh connection, so nobody in between can listen.
3. If WebRTC is not connected 1.5 s later, each side sends its voice as Opus frames over `sendFrame`, encrypted by iroh (`web/relay-audio.js`): AudioWorklet, WebCodecs, 20 ms frames, a small buffer on the other side.
4. If the direct path dies in a call, the page notices after 1 s without packets and uses the relay. The one who answered tries WebRTC again every 10 s.
5. `end` ends the call. Without it, 20 s of nothing do.

| Message | Fields | Goes |
|---|---|---|
| `ring` | call | in order, never stored |
| `offer`, `answer` | call, sdp | in order |
| `candidate` | call, candidate | in order |
| `mic` | call, on | in order |
| `end` | call, reason | in order |
| voice frame | 4 bytes of the call id, u32 number, Opus | QUIC datagram, may be lost |

`pipe/` is a small iroh endpoint in wasm. It stands in for loft's connection and carries only the frames. `server.mjs` serves the page and passes the messages. It could change a fingerprint, so the trial is not private from its own server.

## Try it on an iPhone

`web/pkg` must be there (see the tests below if it is not). No other tool is needed.

```sh
node server.mjs        # 127.0.0.1:8932
```

It prints a link with a secret room. A microphone needs https, so put any https tunnel in front of port 8932 and open the link with that address on both devices. Tap **Call** on one and **Answer** on the other. Use headphones or two rooms, or the devices hear each other.

It uses iroh's public relays and Cloudflare's STUN server. `STUN`, `RELAYS`, `ROOM`, `PORT` and `HOST` change that.

What to look for, first in Safari and then after Share > Add to Home Screen:

1. **Direct** in green, on one Wi-Fi and then with one phone on mobile data. **Through a relay** in orange is the fallback. The checkbox forces it.
2. Lock the phone for 30 seconds in a call. Does the other side still hear it? Its page says "The other microphone is off" if not. Unlock: does the voice come back?
3. Switch to another app, and take a phone call.
4. Set the phone to silent. Is the call still loud?
5. Change **Play on** between speaker and earpiece.
6. Close the app and call again. Does it ask for the microphone again?

## Tests

`TOOLS` is a folder with `wasi-sdk-*`, `wasm-bindgen-0.2.131`, `binaryen-*`, `iroh-relay-v1.7.0`, and `pw/` with the npm package `playwright` and its browsers in `pw/browsers`.

```sh
export TOOLS=/path/to/tools
./build-web.sh
node test/run.mjs webkit                    # caller and callee, about a minute
node test/run.mjs webkit chromium
PUBLIC=1 node test/run.mjs webkit           # delay over the public relays
```

## Results

30 December 2026, one Mac mini, Chromium 161 and WebKit 27.2 (Playwright, headless), iroh 1.7.0. All four pairs of caller and callee passed every test in the last run.

| Question | Result |
|---|---|
| Direct call | Connected 0.1 to 0.2 s after the answer, and both hear sound. The relay server counted under 100 bytes. |
| Forced relay | Both hear sound. The first arrives after 1.7 s, 1.5 s of it the wait for WebRTC. The relay sends 74 to 92 kbit/s for both directions together. |
| Mute | Silence for the peer, who also learns of it |
| Hang up, decline, no microphone, both call at once | Both sides end or agree |
| Reload | The peer knows at once. The call ends, and the next one works. It does not resume, because iOS wants a tap. |
| Page gone without a word | The call ends after the limit and 1 to 2 s more |
| Direct path cut in a call | On the relay after 1.3 to 1.4 s, direct again 0.7 s after the path is back |
| Microphone track ended by force | The page gets a new one when it becomes visible |

Delay from the source of a sound to the playing stream, median. Microphone, loudspeaker and echo cancellation come on top.

| | Direct | Relay on this Mac | Public relay, 65 ms round trip | Bad network |
|---|---|---|---|---|
| Chromium to Chromium | 68 ms | 108 ms | 131 ms | 311 ms |
| WebKit to WebKit | 101 ms | 169 ms | 199 ms | 393 ms |

"Bad network" is a TCP proxy with 40 to 70 ms each way, and 1 of 100 packets 250 ms late. Values between runs vary by up to 100 ms, and the public relay was measured once: in that run WebKit's direct delay was 197 ms too. The relay runs over TCP, so one late packet holds up the rest. The buffer ran empty 7 to 10 times in each bad-network call of about 12 s. Nobody has listened to it yet. Expect short breaks.

In Safari of an iOS 26.5 simulator, 2 s of sound went through the Opus encoder and decoder in 0.3 s. No call was made there.

### What the engines cannot test here

- **Both:** real microphones, echo, loudness, two networks, NAT. Everything ran on one LAN address.
- **WebKit:** its pretend microphone is used without a question, so permission prompts are untested. Playwright cannot click in this build, so the keys do the taps.
- **WebKit on a Mac is not iOS:** locking, background, earpiece, silent switch and phone calls do not exist there.

## iPhone facts

Nothing here is tested on a phone. "Source" is the code of WebKit's main branch on 30 December 2026, which can differ from a release.

| Topic | Fact | From |
|---|---|---|
| Microphone prompt | A Home Screen app asks again after each launch. There is no setting to keep the answer. Open. | WebKit bug 327237, reports up to iOS 27.0.1 |
| Lock or other app, in Safari | The microphone goes on | WebKit bug 239602, comment of 2023 |
| Lock or other app, on the Home Screen | **The microphone stops at once.** | Bug 239602 (2023) and 226620 (2024). No report for iOS 26 or 27, so test it. |
| Why | WebKit mutes the microphone of a hidden page unless the app turns that off | Source: `Document.cpp`, `InterruptAudioOnPageVisibilityChangeEnabled` |
| Hearing while locked | A media element with a live stream goes on while the page has the microphone | Source: `HTMLMediaElement::shouldOverrideBackgroundPlaybackRestriction` |
| Keep the screen on | Wake Lock works in Home Screen apps from iOS 18.4. `call.js` uses it, so the phone does not lock by itself. The side button still locks it. | Bug 254545, Safari 18.4 notes |
| After a phone call | The microphone does not always come back. Ask for it again when the page is visible. | Bug 208516. `call.js` does it. |
| Speaker or earpiece | The speaker is the default. A page can choose from iOS 26 on. | Source: `AudioSessionIOS.mm`; Safari 26.0 notes |
| Same, a trap | `setSinkId` said yes and changed nothing for a stream with one track, until 27.3 | Bug 320087, Safari 27.3 notes |
| Silent switch | Web Audio obeys it by default. The session type `playback` avoids that. `call.js` sets `play-and-record`, and that this helps too is a guess. | Bug 237322 |
| Autoplay | A stream plays without a tap while the page uses the microphone. So the tap on Call or Answer is enough. | webkit.org, "A Closer Look Into WebRTC" |
| Loudness | Sound that does not come from a stream gets quieter with the microphone on. The relay voice is therefore played as a stream. | Bug 236219, open |
| Local addresses | Safari gives them to WebRTC only with access to the microphone, so ask for it first | webkit.org, same article |
| One page at a time | A second page that takes the microphone stops the first | Same article. **Seen in the tests.** |
| Opus in WebCodecs | From Safari 26. Older ones have WebRTC but no fallback. | Safari 26.0 notes. **Seen in the simulator, 26.5.** |

A web app cannot ring like a phone. A closed app can only show a notification, and only an attic can push one.

## What a real version must know

- **Several devices:** `ring` goes to every device of the person. The first `offer` wins, and the others get `end`. The Rust side must do this: `call.js` knows one peer.
- **Never store a ring.** A log entry that arrives an hour later must not ring. A missed call can be an ordinary entry.
- **Datagrams, not the message stream.** A batch of entries would hold up the voice.
- **Main thread:** the relay voice passes through the thread that also draws the app. A slow frame there is a gap. WebRTC does not have this problem. Not measured with GPUI.
- **STUN:** the server sees the public address of both people. The peer sees all addresses that the browser offers.
- **Relay use:** the public iroh relays have limits that we do not control. A call needs about 40 to 46 kbit/s each way.

## Not proven

A real iPhone, a Home Screen app, two networks, NAT traversal, real echo, long calls, Firefox, loft's own app around it.

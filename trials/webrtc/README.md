# Trial: browser to desktop, direct

Can a web app (Rust as wasm) reach a native program directly with iroh, using a relay only for setup and fallback?

**Verdict: yes on one machine, with a small transport of our own.** No iroh patch is needed. Do not promise it for home routers or mobile data until the phone test below passes.

## How it works

1. The page dials the desktop over an iroh relay. That connection proves both iroh identities.
2. The page sends a WebRTC offer on it. The desktop answers with `str0m`.
3. iroh's own QUIC packets then travel in the data channel, as an iroh custom transport (`transport/`). The DTLS fingerprints came over an authenticated connection, and QUIC checks the identity again inside the channel.
4. The live connection moves to the channel. If the channel dies, it moves back to the relay.

iroh 1.7 has no API to add a custom path to a live connection. `transport/src/selector.rs` explains the workaround: never *select* a relay, and open a short second connection over the channel. iroh issues 4565 and 4674 ask for a real API.

## Run it

Needs, in a folder named by `TOOLS`: `wasi-sdk-*`, `wasm-bindgen-0.2.131`, `binaryen-*`, `iroh-relay-v1.7.0`, and `pw/` with the npm package `playwright` and its browsers in `pw/browsers`.

```sh
export TOOLS=/path/to/tools
cargo build --release -p native
./build-web.sh
node test/run.mjs chromium     # about 4 minutes, local relays only
node test/run.mjs webkit
node test/public.mjs webkit    # tiny messages over the public relays
```

## Test from an iPhone

This shows the page to everyone on your Wi-Fi while it runs. It opens nothing to the internet. It uses iroh's public relays and Cloudflare's STUN server.

```sh
target/release/native serve --http 0.0.0.0:8787 \
  --stun stun.cloudflare.com:3478 --page-stun stun:stun.cloudflare.com:3478
```

1. **Wi-Fi:** on the phone, open `http://<this Mac's address>:8787` and press **Run the test**. A green "Direct" box and `PASS` lines mean it works.
2. **Background:** switch to another app for 10 seconds, then for 2 minutes. Each return adds lines to the list.
3. **Mobile data:** reload the page on Wi-Fi, turn Wi-Fi off, keep the page open, and press **Run the test**. An orange "Relay only" box means no direct path was found.

Stop it with Ctrl-C. Rebuild first if `target/` is gone.

## Results

Measured on 30 December 2026 on one Mac mini, iroh 1.7.0. The last full runs had no failures in Chromium or WebKit 27.2 (Playwright, headless). The page also passed its own checks in Safari in an iOS 26.5 simulator.

| Question | Result |
| --- | --- |
| Direct path | ICE pair is LAN address to LAN address. During 50 MB the relay server counted 0 to 360 bytes. |
| Throughput | Chromium 106 to 314 Mbit/s, WebKit 152 to 230, simulator Safari 23 to 70. Native IP at the same time: 50 MB in 0.4 to 1.0 s. |
| Setup | 0.15 to 0.4 s in most runs, from the relay to direct |
| Round trip | under 1 ms, so it says nothing about real networks |
| Direct path lost | The page knows in 5 to 6.5 s. A message sent at that moment arrives after 7 to 9 s. It works in both directions, on the same connection. |
| 5 MB and video rule | Both sides refuse. If the path is lost during a transfer, it stops, but up to about 1.3 MB of it still crosses the relay (the server counts it in and out, 2.6 MB). |
| Browser suspended | 5 s: still direct. 20 s: on the relay, direct again in 1 s. 60 s: the connection is gone and the app must dial again (0.2 s). |
| wasm size | 2.27 MB, 0.98 MB with gzip |

## What a real version must know

- **STUN:** needed for the internet, not for one LAN. The STUN server sees your public address and port. A relay sees both iroh ids, both addresses, times and sizes, but no content. The peer sees your addresses.
- **WebKit and STUN:** a check to the page's public address, on the same LAN, broke WebKit's socket in 14 of 14 tries. The desktop now tries local addresses first (`LOCAL_FIRST`). It then adds the public address, and that step has never run in a test.
- **Workers:** iroh over the relay runs in a worker. `RTCPeerConnection` does not exist there, so WebRTC setup stays on the page.
- **Relay choice:** the peer you dial decides, because you reach it only on its home relay. iroh picks that home by latency, with no priority setting. To prefer an own relay, make it the only one in the list. When a home relay died, moving took 40 to 51 s.
- **str0m:** drain its output after every packet. About 30 waiting DTLS records end the session.
- **Second connection:** while the channel is down but iroh still remembers it, a second connection to the same peer can stall. Use one connection per peer.
- **Not here:** TURN, trickle ICE, IPv6 (this Mac has no public IPv6), browser to browser.

## Not proven

NAT traversal of any kind, a real iPhone, a Home Screen web app, real background suspension on iOS, Windows, Firefox.

`target/` holds only the desktop binary for the phone test. The trial id `0x57525443` is not registered with iroh.

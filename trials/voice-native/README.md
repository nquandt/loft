# Trial: voice calls from the desktop

How does the desktop program make voice calls with (a) a browser that uses its own `RTCPeerConnection`, and (b) another desktop?

**Verdict: it works in tests with fake sound, with one audio engine and two transports.**

- **To a browser:** WebRTC with `str0m`. Proven with Chromium and WebKit.
- **To a desktop:** Opus packets as datagrams on the iroh connection that exists already. No WebRTC. iroh brings the direct path, the relay and the encryption.
- **Echo:** `sonora`, a Rust port of WebRTC's echo canceller, works in a simulated room. **No real microphone or speaker was opened, so nobody has heard this yet.**

## How it works

`engine/` knows no network, `call/` knows no sound.

| Part | Job |
| --- | --- |
| `Core` | Echo, noise, gain, Opus, jitter buffer. No threads, no devices, no clock |
| `Audio` | Runs `Core` on a thread between the devices and the network: `start`, `mute`, `receive`, `levels`. Dropping it ends it. `Outgoing::next` gives the packets to send |
| `Devices` | The trait for microphone and speaker: `SoundCard` (`cpal`) or `FakeDevices` |
| `webrtc` | `str0m` in RTP mode, so the jitter buffer sees every packet as it arrives |
| `direct` | iroh datagrams: a kind byte, the call number, sequence, time, Opus |

**Why not WebRTC between desktops too?** It works (tested), but it needs STUN, and a TURN server or a tunnel when no direct path exists. iroh does all of that already. The second transport has 86 lines.

## Run it

Needs `TOOLS`, a folder with `pw/` (the npm package `playwright`) and `browsers/`. The TURN test opens a server with a random password on your own network address while it runs. Everything else apart from WebRTC's UDP stays on 127.0.0.1.

```sh
export TOOLS=/path/to/tools
cargo test --workspace -- --nocapture          # 25 seconds after the build
cargo build --release --workspace --bins --examples
node test/run.mjs                              # browsers, 30 seconds
```

Echo table (the two commands only write files, they do not speak):

```sh
say -o far.wav --file-format=WAVE --data-format=LEI16@48000 "some long text"
say -v Daniel -o voice.wav --file-format=WAVE --data-format=LEI16@48000 "some other long text"
cargo run --release --example echo -- far.wav voice.wav
```

### With real sound

**`--devices` opens the real microphone and speaker.** It was never run. macOS asks for permission, for the terminal.

```sh
target/release/voice listen --devices          # prints an id; uses iroh's public relays
target/release/voice dial <id> --devices       # on another computer, or another room
target/release/voice serve --devices           # or a browser on the same computer: use headphones
```

Speak on both sides, first with headphones, then with speakers. Ask the other person if they hear themselves. Then talk at the same time. Then switch a headset on and off.

## Results

30 December 2026, one Mac mini. All tests passed in the last run. Delay is from the fake microphone to the fake speaker: add 20 to 50 ms for real devices (an estimate), and the network. It moves with the load of the computer.

| From, to | Delay, good network | 5 % loss, up to 40 ms jitter | Made up by the receiver |
| --- | --- | --- | --- |
| Desktop to desktop, iroh direct | 70 to 80 ms | 90 to 110 ms | 4 to 5 % |
| Desktop to desktop, iroh relay only | 70 ms | not measured | 0 % |
| Desktop to desktop, WebRTC | 70 ms | 130 ms (loss and jitter applied twice) | 7 to 9 % |
| Desktop to Chromium | 75 to 155 ms | 110 to 170 ms | 4 to 5 % |
| Desktop to WebKit | 150 to 180 ms | 185 to 225 ms | 3 to 4 % |
| Chromium to desktop | 70 to 90 ms | 90 to 100 ms | 3 to 4 % |
| WebKit to desktop | 65 to 100 ms | 100 to 115 ms | 4 to 5 % |

- **Loss:** a steady tone was there 98 % of the time. Speech was not judged by ear.
- **Setup:** 0.2 to 0.6 s with a browser, up to 1 s with loss. Desktops with an open connection: under 60 ms.
- **Relay for browsers:** with only a TURN server allowed, both browsers call the desktop. The desktop needs no TURN code.
- **Mute:** silence goes out, in both directions, and the call stays up.
- **End:** when the browser closes, the desktop knows in under 0.1 s. When the desktop closes, the browser needs **6 to 7 s**. So the message channel must carry an "end" too.
- **Lost device:** the engine opens the devices again after 0.5 s (fake device).
- **Long calls:** the 16-bit packet number of RTP wraps after 22 minutes. Most tests start just before that. No call ran longer than 30 s.
- **Processor:** about 4 % of one core, measured with the simulation around it.

### Echo

Simulated room, two synthetic voices. "Voice while both speak" is what is left of the local voice when the other person talks too.

| Room | Echo removed after 4 s | Voice while both speak |
| --- | --- | --- |
| No canceller | 1 dB | -1 dB |
| Delay 10 to 150 ms | 42 dB | -5 to -6 dB |
| Delay 300 ms | 49 dB | -5 dB |
| Echo as loud as what is played | 45 dB | **-22 dB** |
| Speaker that distorts | **19 dB** | -3 dB |
| Clocks 100 ppm apart | 41 dB | -7 dB |
| Noise at -45 dB | 30 dB | -5 dB |
| All of it, delay 150 ms | **19 dB** | -10 dB |

Good rooms are fine. A loud, cheap speaker leaves a quiet echo, and a very loud one makes the call one-way while both speak.

| Choice | macOS | Windows | How we know |
| --- | --- | --- | --- |
| **`sonora`** (BSD-3) | runs | compiles | Measured above, on this Mac |
| `aec3` (MIT or BSD-3), another port | not tried | not tried | Its documentation. The way out if `sonora` stops |
| `webrtc-audio-processing` (the C++ code) | needs meson and ninja | not checked | Its documentation |
| macOS voice processing unit | part of the system, also removes echo | no | Apple's documentation. It turns other apps down, and developers report volume problems. `cpal` does not offer it. Cannot be tested without the real microphone |
| Windows echo cancellation | no | only if the driver has it, build 22621 or later | Microsoft's documentation. Cannot be relied on |
| `nnnoiseless` (BSD-3) | noise only | noise only | Its documentation |

Take `sonora` on both. Try Apple's unit only if a real Mac test fails. From commit titles, Zed also puts all sound through WebRTC's canceller in steps of 10 ms. Its code was not read.

## For the product

- **Message channel:** add offer, answer, ring and end, each with a call number. The fingerprints in the offer are safe there, because the channel proves who is on the other side.
- **`loft-net` throws datagrams away today:** it keeps 1024 bytes and nobody reads them. Voice needs a larger buffer and one reader. `wake` sends the datagram `[0]`, so voice uses kind 1.
- **TURN for browsers:** Cloudflare's costs nothing up to 1,000 GB a month, shared with its other real-time service. One hour of a call is under 50 MB (calculated). The passwords need a secret on a server, so a small worker must make them. Or send the browser's Opus over the iroh relay without WebRTC; not tried.
- **STUN:** `trials/webrtc` has it. It is not here, so this trial works on one network only.
- **macOS:** `Info.plist` needs `NSMicrophoneUsageDescription`. Without it macOS stops the app when it opens the microphone. `bundle-mac.sh` signs only for this computer, so macOS may ask again after each update; a developer certificate ends that. With the hardened runtime (needed for notarization) the app also needs the entitlement `com.apple.security.device.audio-input`.
- **Open the microphone only when the call starts.** While muted it stays open, and so does the system's orange dot.

## Windows

The engine and the WebRTC part pass `cargo check` for `x86_64-pc-windows-msvc` on the Mac. They need no C compiler, no cmake and no nasm. The iroh part could not be checked here: `ring` needs Microsoft's C headers. `loft` has `ring` already. **Nothing was linked or run on Windows.**

`str0m` uses the cryptography of the system (`apple-crypto`, `wincrypto`). Its feature `rust-crypto`, which `trials/webrtc` uses, brings in `aws-lc`: C code.

## Dependencies

New for `loft`. No licence in the whole tree, for any system, requires copyleft.

| Crate | For | Licence |
| --- | --- | --- |
| `cpal` 0.18.2 | Microphone and speaker | Apache-2.0 |
| `sonora` 0.3.0 | Echo, noise, gain, sample rates | BSD-3-Clause |
| `neteq` 1.0.4 | Jitter buffer, port of WebRTC's | (MIT or Apache-2.0) and BSD-3-Clause |
| `ropus` 0.12.18 | Opus | BSD-3-Clause |
| `rtrb` 0.4.1 | Queue for the audio callbacks | MIT or Apache-2.0 |
| `str0m` 0.26.0 | WebRTC | MIT or Apache-2.0 |

Tests only: `turn`, `webrtc-util`, `iroh-relay`, `hound`, `fastrand`. All MIT, Apache-2.0 or both.

Size on macOS, stripped: 2.0 MB for the engine, 3.2 MB more for `str0m`.

`sonora`, `neteq` and `ropus` are young ports with few authors. If one fails, `Core` is the only file that changes. The C version of Opus needs cmake.

## Not proven

Real microphones, speakers and headsets, on any system. How speech sounds. Two computers. Home routers and mobile data. A real iPhone. Windows. Firefox. Calls longer than 30 seconds. A change of network during a call. Two people who call each other at the same moment.

# Trial: calls between the desktop and the web app, with libWebRTC

Can the desktop program make voice, video and screen calls with the web app as it is today, with libWebRTC through LiveKit's Rust bindings?

**Verdict: yes, in tests with fake sound and pictures.** The web app's `call.js` was not changed. Chromium and WebKit both work, whoever calls.

- **Video and screens: take libWebRTC.** It has everything that `str0m` leaves to us: encoders, decoders, the bit rate, the picture's jitter buffer. A Mac encodes H.264 in hardware.
- **Voice: also libWebRTC, if video comes.** One connection carries both, and the web app expects that. For voice alone, `str0m` with the engine of `trials/voice-native` works as well and is much smaller.
- **Relay: the engine of `trials/voice-native`.** libWebRTC gives us no Opus packets, so the web app's datagrams need our own Opus and jitter buffer. Both were used together here.
- **Conditions:** the bindings have gaps and crash on some calls (below), and FFmpeg must be left out for its licence.

**No real microphone, camera, speaker, screen or window was opened. Nobody has heard or seen this yet.**

**Later:** it also builds and connects on Windows and Linux, on GitHub's computers. Windows needs the C runtime inside the program (`+crt-static`). Linux needs clang 21 and must link GLib, which the bindings forget. On Windows the program says that it can send H.264, but the stubs cannot: take it out before pictures come. The voice part became `crates/loft-call`.

## How it works

| Part | Job |
| --- | --- |
| `call/src/call.rs` | The native side of `call.js`: the same signals, the same order, the same times |
| `call/src/sound.rs` | Test tones, or real devices (`cpal`) with libWebRTC's echo canceller. Opus for the relay |
| `call/src/picture.rs` | Test pictures, the real screen, and what comes in. Each test picture carries its time in 40 squares, so the other side can measure the delay |
| `call/src/sdp.rs` | Chooses the codec. The bindings cannot |
| `call/src/no_ffmpeg.rs` | Empty functions that keep FFmpeg and OpenH264 out of the program |
| `call/src/serve.rs` | A page with the product's `call.js`, and a WebSocket for the signals |
| `show/` | Decoded pictures in GPUI |
| `together/` | GPUI, iroh, `str0m` and libWebRTC in one program |

## Run it

Needs Xcode's command line tools, and `TOOLS`, a folder with `pw/` (the npm package `playwright`) and `browsers/`. The first build downloads libwebrtc (114 MB for this Mac) from LiveKit's releases.

```sh
export TOOLS=/path/to/tools
cargo test --release --workspace
cargo build --release --workspace --bins --examples
node test/run.mjs                    # calls, relay, pictures: about 15 minutes
node test/run.mjs chromium calls     # one browser, one test. Also: minute, again
node test/show.mjs webkit            # a browser's pictures through GPUI, offscreen
target/release/show measure          # what drawing costs
target/release/together              # no clash with iroh and str0m
target/release/examples/echo far.wav voice.wav   # speech files: see trials/voice-native
```

### With real sound and pictures

**This was never run.** It opens the real microphone and speaker. macOS asks for permission, for the terminal. Use headphones: the page and the program are on the same Mac.

```sh
target/release/show call --devices                   # then open http://127.0.0.1:8990 in a browser
target/release/show call --devices --real-screen 0   # its button for the screen shows the real one
```

The window draws what the page sends. The desktop has no camera here: the bindings bring none, so its camera button shows a test picture. The page answers only on this computer.

## Results

30 December 2026, Mac mini M4, 16 GB, other programs running.

### Calls

All of these pass in Chromium 161 and WebKit 27.2, with the page as the caller and as the one who answers: ring, decline, offer from the one who answers, candidates one by one, `mic`, `picture` and the second offer, mute, ICE restart, hanging up, a second call. Ping and pong were read in Chromium over the relay.

| | Chromium | WebKit |
| --- | --- | --- |
| Both talk after the answer | 50 to 110 ms | 60 to 130 ms |
| Sound to the page | 67 to 73 ms | 117 to 122 ms (*) |
| Sound to the desktop | 63 to 77 ms | 88 to 124 ms (*) |
| Relay only, to the page / to the desktop | 82 to 91 / 72 to 78 ms | not run |

(*) With a second connection on the way. In WebKit any sound of a page goes to the real speaker, so its test tone comes from the native program, and what it hears goes back there.

- **Relay:** it starts after 1.7 s, because `call.js` first waits for a direct path.
- **Silence is silence:** a muted side gives no bursts, and the loudest sample is 0.
- **30 calls in a row** with pictures both ways: memory stays at 67 MB, then 56 MB.
- **One minute** with sound and a 1080p screen in both directions: 50 % of a core and 130 MB with AV1 out, 21 % and 44 MB with H.264 out. No packet lost.

### Pictures

30 frames a second are made. "Processor" is the whole native program, in % of one core. Hardware encoding also costs time in a process of the system, which is not counted.

From the desktop to the page. The two numbers are Chromium / WebKit.

| | Codec | Seen, fps | Delay, ms | Processor | Encoder |
| --- | --- | --- | --- | --- | --- |
| Camera 720p | VP8 | 28 / 30 | 38 to 44 / 23 to 33 | 23 to 30 / 17 to 45 % | libvpx |
| | VP9 | 28 / 30 | 35 / 24 | 44 / 26 % | libvpx |
| | AV1 | 28 / 30 | 31 to 41 / 36 | 30 to 35 / 71 % | libaom |
| | H.264 | 28 / 30 | 30 / 28 | 5 to 9 / 25 % | **VideoToolbox** |
| | H.265 | - / 30 | - / 33 | - / 15 % | **VideoToolbox** |
| Screen 1080p | VP8 | **19 to 28** / 30 | 40 to 104 / 55 | **33 to 255** / 72 % | libvpx |
| | VP9 | 26 / 27 | 48 / 42 | 52 / 27 % | libvpx |
| | AV1 | 28 to 30 / 30 | 46 to 57 / 45 | 34 to 46 / 67 % | libaom |
| | H.264 | 28 / 30 | 37 to 43 / 67 | 4 to 12 / 19 % | **VideoToolbox** |
| | H.265 | - / 30 | - / 63 | - / 21 % | **VideoToolbox** |

- The H.264 camera went out **smaller than 720p** (480 x 264 to 640 x 360): the bit rate had not grown yet. VP8 did the same in one run.
- One VP8 screen run took 2.5 cores and fell to 19 fps. The others did not.

From the page to the desktop:

| | Codec | Seen, fps | Delay, ms | Processor | Decoder |
| --- | --- | --- | --- | --- | --- |
| Camera, Chromium | VP8, 360p to 540p | 24 to 29 | 19 to 26 | 6 to 15 % | libvpx |
| Camera, WebKit | VP8, 720p | 28 | 25 | 20 % | libvpx |
| Screen 1080p | AV1 | 25 to 28 | 22 to 39 | 10 to 19 % | dav1d |
| Screen 1080p, no AV1 | VP9 | **19 to 22** | 39 to 104 | 18 to 19 % | libvpx |

- **VP9 fails the test in Chromium** (the limit is 20 fps). The page itself encodes only 19 fps, and the desktop shows all of them. This is one possible reason for choppy screens between two browsers.
- When the page's picture freezes, or is switched off, 0 frames arrive.
- WebKit chose H.264 for the camera when the desktop called. VideoToolbox decodes it.
- **Only H.264 and H.265 use the hardware.** The bindings' list for VideoToolbox also names VP8, VP9 and AV1, but these run in software.

### Drawing in GPUI

1080p, 30 a second, in an offscreen window of 2560 x 1440 dots, on the real graphics card:

| Way | Processor | To make | To draw | Copies on the processor |
| --- | --- | --- | --- | --- |
| Nothing | 1.4 % | | 0.2 ms | |
| `surface` | 7.6 % | 2.0 ms | 0.2 ms | 1, or **0** for H.264 from VideoToolbox |
| `img` with a `RenderImage` | 22 % | 2.4 ms | 4.1 ms | 2 |

- **Mac: `surface`. Windows and Linux: `img`.** In this version of GPUI, `surface` draws nothing on Windows (an empty function, read in the source). 22 % is a number from the Mac, not from Windows.
- **From a browser to GPUI:** 25 to 30 fps, 26 to 119 ms old when drawn, 8 to 28 % of a core with the whole call. The time was read back from the drawn window.
- **Memory stays level** after opening and closing 40 times. A leak on purpose shows: 365 to 829 MB in 5 s.
- `drop_image` is polite, not needed: GPUI keeps at most 64 MB of images that nobody draws.
- **GPUI crashes when a window closes right after a `surface`** (2 of 3 tries). The graphics card finishes later and needs a cache that went with the window. A pause of 50 ms before closing avoids it. The right fix is small and belongs in GPUI.
- `surface` expects colours from 0 to 255, and video has 16 to 235. Convert, or black is grey.

### Echo

libWebRTC's own canceller in the simulated room of `trials/voice-native`:

| Room | Echo removed after 4 s | Voice while both speak | `sonora` |
| --- | --- | --- | --- |
| No canceller | 0 dB | 0 dB | 1, -1 dB |
| Delay 10 to 150 ms | 41 to 43 dB | -5 to -9 dB | 42, -5 to -6 dB |
| Delay 300 ms | 52 dB | -6 dB | 49, -5 dB |
| Echo as loud as what is played | 45 dB | **-35 dB** | 45, -22 dB |
| Speaker that distorts | **18 dB** | -1 dB | 19, -3 dB |
| Clocks 100 ppm apart | 29 dB | -9 dB | 41, -7 dB |
| Noise at -45 dB | 28 dB | -4 dB | 30, -5 dB |
| All of it | **15 dB** | -10 dB | 19, -10 dB |

They are the same design, and `sonora` is as good. libWebRTC is no reason to expect better echo.

## Sound with real devices: two ways

- **Our own devices (`--devices`), the choice here.** `cpal` opens them. Our code gives what is played and what is recorded to `AudioProcessingModule`, then to `NativeAudioSource`. The options of `NativeAudioSource` for echo and noise do nothing.
- **libWebRTC's devices (`--webrtc-devices`).** Fewer lines, and echo, noise and gain switch on by themselves. But our code never sees the microphone, so **the relay is impossible**, and so are level meters.

## Screen capture

The bindings bring it (`desktop_capturer`), for screens and for windows. Read in the source, **not run**.

| | Mac | Windows |
| --- | --- | --- |
| How | ScreenCaptureKit | Windows.Graphics.Capture, or DXGI |
| Choice | The system's picker, or our own list with a number and a title for each. With the picker the list is empty | Our own list. No pictures of them |
| Permission | Screen Recording, in System Settings. The app must start again | None |
| Pictures | BGRA in normal memory, so one more copy | The same |

- **Signing:** macOS ties the permission to the signature. `bundle-mac.sh` signs only for this computer, so macOS may ask again after each update. A developer certificate ends that.
- **`Info.plist`** needs `NSMicrophoneUsageDescription` and `NSCameraUsageDescription`. With the hardened runtime also the entitlements for `audio-input` and `camera`.
- **Camera:** the bindings have none for the desktop. It needs another crate or our own code for AVFoundation and Media Foundation.

## What a real version must know

**The bindings crash or surprise:**

- `RtpSender::set_track(None)` ends the program: the C++ side reads a null pointer. Use a track whose source never gives a picture.
- A `NativeVideoSource` of size 0 x 0 ends the program too. An ordinary one sends black pictures until the first real one; `new_encoded` does not.
- There is no way to set the direction of a transceiver, or the codec of one encoding (`call.js` does both). Workarounds: add a track, and change the order of codecs in the SDP. So the desktop has **one codec for a call**, not one for the camera and one for the screen.
- `OfferOptions::default()` refuses sound and video. Set both fields to `None`.
- A task that reads a video stream keeps the track alive after the call. Stop it yourself.

**Codec:** on a Mac, H.264 for all that goes out, since it costs least. On Windows, AV1 for screens and VP8 for the camera. Encoders in hardware on Windows were not looked at.

**In `call.js`, seen by the way:** after a shared screen, the camera stays on AV1 in both browsers. `delete it.codec` does not bring the first codec back. On a phone that costs battery.

**Addresses:** a page that may not use the microphone hides its address behind a `.local` name. The desktop skips these, because looking them up can make macOS ask about the local network. The calls connect anyway on one computer. **Between two computers this was not tried.**

## Costs

| | |
| --- | --- |
| Smallest program with libWebRTC, stripped | 14 MB (`loft` today: 30 MB) |
| `call` / `together`, stripped | 17 MB / 29 MB. `call` is 8 MB as a download |
| Clean build of the bindings, with the download | 66 s |
| Clean build of `together` after that, with GPUI and iroh | 83 s |
| Build again after a change | 1.5 to 7 s |
| Download | 114 MB Mac, 272 MB Windows, 156 MB Linux |
| Build folder | 1.1 GB for libwebrtc alone, 6 GB for this whole trial |
| Tools | Mac: Xcode's clang. No cmake, no ninja |

**No clash on the Mac.** `together` has BoringSSL (libWebRTC), `ring` (iroh) and the system's cryptography (`str0m`) in one program. All three made encrypted connections at the same time, 20 times. But BoringSSL and Opus are in there under their ordinary names, so **a crate that brings OpenSSL or the C version of Opus could clash**.

**Windows, read in the build script, not tried:** Microsoft's build tools with C++20 and the Windows SDK, and the release C runtime also in debug builds. The empty functions of `no_ffmpeg.rs` must be tried there first. Without FFmpeg, Windows cannot decode H.264: take it out of the offer. **Linux** needs clang 21 or newer.

## Licences

`libwebrtc` and `webrtc-sys` are Apache-2.0, with some MIT parts. The notices inside the prebuilt file name: webrtc, abseil, boringssl, dav1d, **ffmpeg**, fft, fiat, g711, g722, libaom, libc++, libjpeg_turbo, libsrtp, libvpx, libyuv, ooura, openh264, opus, perfetto, pffft, portaudio, protobuf, rnnoise, spl_sqrt_floor, zlib.

- **FFmpeg is LGPL 2.1 and sits inside the program by default.** All rights are reserved in loft, so it has to go. `no_ffmpeg.rs` does it: after that, none of its code is in the Mac program. A test in the build should check this for each system.
- **OpenH264 is BSD-2, but patents are a separate matter.** Cisco pays only for the file that Cisco itself hands out, not for a copy inside another program. It is left out in the same way. H.264 then comes only from the system. This is not legal advice.
- All others are permissive. Their texts must go with the product.

## Not proven

Real microphones, speakers, headsets, cameras, screens and windows. How speech sounds and how pictures look. Windows and Linux: nothing was built. Two computers, home routers, STUN, a change of network, lost packets. A real iPhone and Safari itself. Firefox. The relay with WebKit. A call longer than one minute. The microphone switched off by the system during a call.

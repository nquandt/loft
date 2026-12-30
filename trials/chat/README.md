# Chat trial

Throwaway trial: one chat screen in Zed's GPUI, as a Mac app and as a wasm web app. It answers one
question: is GPUI good enough for typing on phones? GPUI is pinned to commit `8033604e` (2026-12-29);
`Cargo.toml` says why not v0.3.0.

## Run

Desktop: `cargo run --profile desktop -p chat-desktop`

Web: `TOOLS=/folder/with/the/tools node scripts/web.mjs`, then open http://127.0.0.1:8790/?debug=1.
It needs `wasm-bindgen` 0.2.130 and `wasm-opt` (Binaryen 134). `node scripts/web.mjs serve` serves the
last build. The server listens on this computer only.

| Address option | Effect |
| --- | --- |
| `debug=1` | Overlay: frame rate, longest frame, WebGPU or WebGL2, sizes |
| `gpu=webgl`, `gpu=webgpu` | Use only that one |
| `bench=600&step=40` | Scroll by itself for 600 frames, log the frame times |

`CHAT_SHOT=folder cargo run --profile desktop -p chat-desktop --features shot` writes PNG pictures
without a window.

## Results (2026-12-30, this Mac, headless browsers with iPhone 15 emulation)

- wasm: 8.1 MB raw, 3.2 MB gzip, 2.4 MB brotli.
- Start: under 0.1 s from this computer; 2.3 s with 10 Mbit/s, 60 ms delay and a 4 times slower CPU.
- Scrolling 10,000 messages: 60 frames a second in Chromium and 100 in WebKit (their limits). Main-thread
  work per frame: about 1 ms, 2.5 ms with a 4 times slower CPU.
- Typing, autocorrect, composition, emoji, paste, selecting, sending, long press and Copy work in both
  engines. WebKit composition was tested with made-up events, not a real IME.

No real iPhone was used.

## Known gaps

- Screen readers get one empty text box: official GPUI has no web accessibility.
- On plain `http://` (not 127.0.0.1) Copy stops the whole app: GPUI does not check that the browser has a
  clipboard there. Use HTTPS.
- A tap on any button while the list still glides only stops the list.
- No undo, no drag handles on a selection, no scrolling while a selection is dragged past the edge.

## Patches for GPUI, parked

`patches/` fits GPUI `8033604e`: clone it, `git am` them, and point `Cargo.toml` at the clone. 0001 stops the Copy crash without a clipboard; it compiles. 0002 is the start of web accessibility; it compiles but was never run.

## On a real iPhone (30 December 2026, home-screen app, WebGPU)

Seen in the owner's screenshot: typing, emoji, dictation, pasted text and typing after a lock all arrived. The message box sits directly above the keyboard. 60 frames/s, longest gap 50 ms in 5 s, start 947 ms. The owner's verdict: typing and scrolling are fine. Phones use GPUI.

To fix in the real app:
- iOS blurs a strip below the status bar, and the header title sits in it. The header needs more space at the top.
- iOS adds its own bar (up, down, done) above the keyboard for web text fields. Plan the phone layout with that space gone.

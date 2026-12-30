//! The web app: single-threaded wasm on stable Rust, so the server needs no special headers.
//! `node crates/loft-web/build.mjs` builds it. `web/host.js` starts it and talks to the browser.

#[cfg(target_family = "wasm")]
mod app;
#[cfg(target_family = "wasm")]
mod calls;
#[cfg(target_family = "wasm")]
mod client;
#[cfg(target_family = "wasm")]
mod files;
#[cfg(target_family = "wasm")]
mod host;

#[cfg(target_family = "wasm")]
fn main() {
    app::start();
}

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!("This program is for browsers: node crates/loft-web/build.mjs");
}

mod contract;
mod memory;
// These use a key file, which works on Unix only.
#[cfg(unix)]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

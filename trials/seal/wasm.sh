#!/bin/sh
# Runs the trials in wasm under node. The HPKE variant runs exactly as it is. p2panda-encryption 0.8.3 reads the clock through
# std::time, which panics in browsers, so a copy with `web-time` swapped in is used here only.
# WASM_PACK_CACHE decides where wasm-pack keeps wasm-bindgen.
set -eu
cd "$(dirname "$0")"
wasm-pack test --node . --no-default-features --features hpke --test rules -- --nocapture
src=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/p2panda-encryption-0.8.3 | head -1)
rm -rf .patched && mkdir .patched && cp -R "$src" .patched/p2panda-encryption
cd .patched/p2panda-encryption
sed -i.bak 's/use std::time::{Duration, SystemTime, UNIX_EPOCH};/use std::time::Duration;use web_time::{SystemTime, UNIX_EPOCH};/; s/std::time::SystemTimeError/web_time::SystemTimeError/' src/key_bundle/lifetime.rs
sed -i.bak 's/^use std::time::/use web_time::/' src/data_scheme/group_secret.rs
printf '\n[dependencies.web-time]\nversion = "1.1"\n' >> Cargo.toml
find . -name '*.bak' -delete
diff -ru "$src/src" src || true
cd ../..
cp Cargo.lock .patched/Cargo.lock.before
trap 'cp .patched/Cargo.lock.before Cargo.lock' EXIT
patch="patch.crates-io.p2panda-encryption.path=\".patched/p2panda-encryption\""
wasm-pack test --node . --no-default-features --features panda --test rules --config "$patch" -- --nocapture
wasm-pack test --node . --no-default-features --features mls,olm --test mls --test olm
[ "${1:-}" = speed ] || exit 0
export CARGO_PROFILE_RELEASE_OPT_LEVEL=3
wasm-pack test --node --release . --test speed --config "$patch" -- --nocapture

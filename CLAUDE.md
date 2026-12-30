# loft

A peer-to-peer chat app for groups of friends: Rust, Zed's GPUI, iroh. The name is lowercase.

- Architecture: https://claude.ai/artifact/7tSErLnNcusV2fNsAWFfpn
- Screens (the look is "Slate"): https://claude.ai/artifact/3GY75SAwbak4oRp3hoXtj1

## Structure

The crate graph is the architecture. `cargo xtask layers` checks it against `LAYERS` in `xtask/src/main.rs`.

base → adapter → testkit → feature → client → interface → program → e2e

- A crate depends only on its own layer or an earlier one. A feature never depends on another feature.
- Features meet in three ways only: a record in `loft-data`, a pure rule in `loft-rules`, or one small trait that the feature in need declares and the program supplies. Such a trait ships a fake (feature `testing`) and one contract test for both.
- Only the interface and the programs use GPUI. Programs only wire things together.
- `loft-data`, `loft-rules` and all features compile for wasm. Add each one to `WASM` in xtask.
- One integration test binary for each crate: `tests/it/main.rs`.
- No re-exports of other loft crates. No shared state struct with public fields.
- Add a crate or a dependency only when code needs it.

The older projects `connect` and `skiff` were lab experiments. Learn from them, but do not copy or depend on their code.

`trials/` is throwaway code, outside the workspace. The product never depends on it.

## Before a commit

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask check`

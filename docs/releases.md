# Releases of the desktop program

## Make one

1. Everything is on `main`, and its checks passed.
2. `git tag v0.2.0 && git push origin v0.2.0`

The tag runs all checks again, builds for each system, starts each packed program once, signs, and publishes. Installed programs find it within three hours, or when somebody presses "Look again". The web app is released on its own: friends need the same version, so do both.

A release cannot be taken back from those who have it. Make a newer one instead.

`licenses.txt`, a file of each release, has the licence texts of everything inside the program.

## How an update works

`crates/loft-update` does the work, `crates/loft-desktop/src/update.rs` decides when.

- `release.json` on the newest release names the version and the size and SHA-256 of each archive. An Ed25519 signature covers its text. The public key is `crates/loft-desktop/release-key.txt`, built into the program.
- loft takes only a newer version. It downloads, checks, unpacks beside itself, and asks the new program for its version. Only then does the new one take the place of the old one, with two moves.
- loft is installed in the person's own folders, so nobody needs an administrator: `~/Applications/loft.app`, `%LOCALAPPDATA%\Programs\loft`, `~/.local/lib/loft`.
- Without the person's yes nothing is downloaded. "Update by itself" is off at first; if it is on, loft restarts only while its window is not in front and nothing is unsent.
- A build that is not a release has no updater. `LOFT_RELEASE`, `LOFT_RELEASE_PLACE` and `LOFT_RELEASE_KEY` at build time make a test release; `examples/try.rs` updates without a window.

## The signing key

The secret half is in Azure Key Vault, with a copy as `LOFT_RELEASE_SECRET` in the GitHub environment `release`, which only version tags can use. Whoever has it can give a program to everyone. If it is lost, installed programs can never update again, and everybody must install once more.

## Before version 1

Different versions may not work together, and old data may not open. Say so in the notes of a release if it matters.

## Not there yet

- An Apple developer certificate. Without it, a Mac refuses a loft that a browser downloaded; the install script has no such problem. The Keychain knows loft only by its name `dev.femur.loft`, which another program of the same person could claim. A certificate changes that identity, so each Mac will ask for the password once.
- A Windows certificate. A loft.exe that a browser downloaded gets a warning.
- Macs with an Intel chip, PCs with an ARM chip.
- On Linux the key of the store is a file that only its owner can read, not in a key store.

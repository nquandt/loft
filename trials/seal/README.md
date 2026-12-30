# Sealing trial (throwaway)

How should a group chat without a server encrypt? Run on 29 and 30 December 2026.

## Verdict

**Build on HPKE**: a random room key per change, sealed to each device with the `hpke` crate in base
mode, inside log entries that their author signs. Membership, key choice and repair are our own rules in
`src/rules.rs`. p2panda-encryption needs the same rules, so it saves us little and adds the problems below.

The rules are security-critical and unreviewed. Get a professional review before relying on them.

OpenMLS forks on concurrent changes and gives no history. vodozemac is for two people only.

## Layout

- `src/rules.rs`: the rules, shared by both variants.
- `src/carrier/sealed.rs`: HPKE. `src/carrier/session.rs`: p2panda's two-party channel.
- `tests/rules.rs`: one suite, run for both. `limit_*` tests pass when the problem is present.

## Run

    cargo test                                       # native
    cargo test --features upstream --test upstream   # p2panda's own group code, no help from us
    cargo test --profile speed --test speed -- --nocapture --test-threads=1
    ./wasm.sh            # wasm under node; add `speed` for timings
    cargo run --example restart save /tmp/s && cargo run --example restart load /tmp/s

`WASM_PACK_CACHE` sets where wasm-pack puts its tools. HPKE runs in wasm unpatched. For p2panda, `wasm.sh`
makes a temporary copy that uses `web-time`, because `std::time` panics there.

## Results

| | HPKE | p2panda |
|---|---|---|
| Shared tests (28), native and wasm | pass | pass, wasm needs the clock patch |
| Old backup restored | pass, no failures | heals after 3 failed packets |
| Same device running twice | pass, no failures | heals after 4 failed packets |
| Bad or expired address blocks nobody | pass | pass (native only) |
| Process restart | pass | pass |
| Log recorded, device state stolen later | opens 11 of 11 keys; 5 of 11 after a new address | 6 of 11; 0 after a new address |
| Copied state, device recovers by | publishing a new address | sending keys itself |
| Create, 100 devices | 24.5 KB, 10 ms | 65.7 KB, 18 ms |
| Add a person | 0.6 KB, 0.2 ms | 1.5 KB, 0.4 ms |
| Remove a person | 11.5 KB, 4 ms | 35-41 KB, 5-11 ms |
| Seal / open 10,000 messages | 13 / 6 ms | 13 / 6 ms |
| wasm, brotli, before wasm-opt | 109 KB | 218 KB |
| Crates in the wasm build | 53 | 124 |

Times are native, on a busy Mac. Wasm takes about twice as long.

## Not covered

- Entry signatures: assumed to be checked by the log.
- A member who leaks keys. Messages a removed member backdates: shown, but `is_late` marks them.
- A member can force a key change per complaint. Entries with unknown deps wait without limit.
- Each entry stores its whole history as a set. Fine here, too slow and large for a real log.
- Nobody but the founder can remove the founder's device.

---
name: verify-sui-indexer-core
description: Launch, health-check, drive and capture evidence for sui-indexer-core (the suix CLI, a Rust indexer that stores Sui mainnet checkpoints). Use to prove a change works on the real app before reporting done.
---

# Verify sui-indexer-core

The app is one CLI, `suix` (crate in `indexer/`). Main surface: CLI. It talks to two public gRPC
endpoints (archive.mainnet.sui.io and fullnode.mainnet.sui.io, set in the config) and writes a
store directory. No ports, no auth, no secrets, no seed data. Built in Unit 1: `live` and
`coverage` (fast mode). Other subcommands exit 2 "not in this unit".

## Setup (once per shell)
- Toolchain on the box: `source /workspace/scratch-sui-indexer-core/env.sh` (rustup 1.98.1; sets
  `CARGO_TARGET_DIR=/workspace/scratch-sui-indexer-core/target`). Elsewhere rustup reads
  `indexer/rust-toolchain.toml`. The build needs `make` and `clang`/`libclang` (rocksdb and jemalloc
  come in through sui-checkpoint-blob-indexer); on Debian `sudo apt-get install -y make clang libclang-dev`.
- Build: `cd indexer && cargo build --release` (cold about 5 min). Binary:
  `$CARGO_TARGET_DIR/release/suix` (or `indexer/target/release/suix`).
- Isolation: every run uses its own config copy with its own `store_dir`, so two runs can go side
  by side on different store dirs. Never point a verify run at someone else's store.

## One command (doctor, launch, drive, evidence)
From the repo root:
```
EVID=.engineering/evidence/<task>/live-coverage-$(date +%Y%m%d-%H%M%S)
.cursor/skills/verify-sui-indexer-core/scripts/live-coverage.sh "$EVID" 60 200
```
Exit 0 = every check PASS; `$EVID/checks.txt` lists each one. `SUIX=<binary>` overrides the binary.
The scratch dir with the config and store is the `work=` line in `$EVID/run-info.txt`.

## Launch
- Config: copy `config/suix.example.toml` and set `store_dir` to a fresh absolute path.
- Command: `suix live --config <cfg> > live.log 2>&1 &` and keep `$!`.
- Ready signal: the log line `Updated watermark ... pipeline="checkpoint_blob"` (first committed
  watermark, usually within 10 s). `suix live starting l0=<n>` only means the process started.
  The first start records L0 (the full node tip) in `<store>/_suix/state.json`.
- Teardown: `kill -TERM <pid>`. Graceful: the log ends with `live stopped` and the watermark is
  committed. `timeout 60 suix live ...` does the same and exits 124.

## Doctor (read-only)
`suix coverage --json --config <cfg>`
- Store exists: exit 0 and JSON with `ranges`, `missing`, `fullnode_height`. The network is
  reachable when `fullnode_height` is set and there is no `fullnode_error`.
- Store missing: exit 1 with `store_dir <path> does not exist`, and nothing is created. coverage
  never writes or sweeps temps, so it is safe to run while `live` runs.

## Drive
One file per feature in `features/`:
- `features/live.md`: follow the tip and store checkpoints.
- `features/coverage.md`: stored and missing ranges, bytes, lag.
- `features/crash-restart.md`: kill -9 and restart without gaps.
Done check of plan.md Unit 1: `timeout 60 suix live --config <cfg>; suix coverage --json --config <cfg>`
shows exactly one range `[L0, hi]` with `hi - L0 >= 200` and `missing: []`.

## Evidence
Save under `.engineering/evidence/<task>/` (gitignored). The script keeps `run-info.txt` (binary
sha256, commit, times, live exit), `config-used.toml`, `doctor-coverage.out`, `live.log`,
`coverage.json`, `coverage-checks.txt`, `state.json`, `watermark.json`, `live_bytes`,
`store-summary.txt` (blob count, temp count, blob bytes on disk) and `checks.txt`.
What proves it: the user path (live log and coverage JSON), the resulting state (state.json,
watermark, files on disk) and the side effects (store_bytes equals blob bytes on disk, no temps).

## Cleanup
- Stop only the PID you started (`$EVID/live.pid`). Never kill by name.
- The scratch store (the `work=` dir under /tmp) is yours to remove once the evidence is copied.
  Run `python3 .engineering/hooks/guard.py check-command "$PWD" "rm -rf <work dir>"` first and obey it.
- The evidence stays.

## Checks
`.engineering/check.sh` runs lint (clippy -D warnings), typecheck and test; `--ci` adds the release build.

## Gotchas
- The archive can answer HTTP 429 during long gap fills (Unit 4 adds throttling). Short runs from
  the tip use the full node stream and are not affected.
- `hi - L0` grows about 4 per second, so 60 s gives about 240 and a 200 minimum has a small margin.
  A slow network start eats into it; rerun with 90 s before calling it a failure.
- One extra blob above the watermark after a stop is normal (concurrent commits); coverage counts
  only up to the committed watermark.

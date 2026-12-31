# Done-check runners (plan.md Unit 6)

Six scripts that produce the evidence for spec.md "Done means" (spec.md:136-143). Run them on your
Mac (Apple Silicon, macOS 15). Each one writes
`.engineering/work/sui-indexer-core/evidence/<NN>-<name>/` and ends with one verdict line. eng-verifier
writes verify-report.md from that folder.

| Last line | Exit | Meaning |
| --- | --- | --- |
| `PASS <name> (<n> checks)` | 0 | every check passed at default knobs: the only evidence |
| `FAIL <name> ...` | 1 (a check failed) or 2 (stopped early) | not evidence; the line names the failed checks |
| `SMOKE <name> (... not evidence: ...)` | 3 | every check passed, but a smoke override was set (shorter run, dry network cut, short chunk) |
| (none) | 130 | interrupted (Ctrl-C or SIGTERM); the exit trap still restores the network and stops suix |

| Script | Proves | Build | Expected time | sudo |
| --- | --- | --- | --- | --- |
| 01-live10.sh | R1: 10-min live run, 1 range, lag <= 60 s | release | ~11 min | no |
| 02-kill9.sh | R5: 3 random kill -9 + 1 with a temp on disk, then audit --decode | release | ~10-25 min | no |
| 03-netcut.sh | R6: 3-min network cut + injected 429 burst, recovers alone | `--features fault` | ~15-25 min | yes (network cut) |
| 04-chunk-compare.sh | R2, R3: verify-chunk on a 10,000-checkpoint chunk | release | ~45-90 min (makes the chunk first; the compare alone took 26 min on a Linux box) | no |
| 05-offline-read.sh | R3, R4: suix read over >= 10,000 checkpoints with the network off | release | ~2-5 min | yes (network cut) |
| 06-cap.sh | R7: Unit 5 cap check (plan.md:73) in phases P0-P5 + Z, caps per phase | release | ~65-80 min | no |
| 07-dash.sh | monitoring-dashboard R1-R10 (`suix dash`; its own spec and evidence folder, section below) | release | ~25 min (~18 min with `SMOKE=1`) | no |

Times are estimates (archive speed and the live rate of about 4 checkpoints/s decide them). The public
archive answers real 429s when backfill runs at 8 streams; the throttle then drops to 1 stream and
climbs back, which makes backfill (04, 06) slower than its stream count suggests.

## Prerequisites
- Rust via rustup (`indexer/rust-toolchain.toml` picks the toolchain), Xcode command line tools
  (git, clang, make), `python3` and `curl` (both come with the command line tools).
- Network access to archive.mainnet.sui.io and fullnode.mainnet.sui.io.
- Free disk: >= 12 GB on the volume holding `SUIX_WORK` (06 checks it first and stops with exit 2
  below 12 GB; it writes about 4 GB: one chunk, live through P1 and P2, 0.3 + 0.2 + 0.2 GB, the
  refill. 04 about 1 GB, 02 and 03 a few hundred MB each).
- Config: none needed. The scripts copy `config/suix.toml` (or `config/suix.example.toml` when there
  is no suix.toml) and override `store_dir`, `control_path` and, in 06, the caps. Every script uses
  its own fresh store under `SUIX_WORK` (default `~/suix-done-check`), except 04 and 05, which share
  `SUIX_STORE` (default `~/suix-done-check/chunk-store`). Your real store is never touched.

## Build (from the repo root)
```
cd indexer
cargo build --release                                            # 01, 02, 04, 05, 06
cargo build --release --features fault --target-dir target/fault  # 03 (test build)
cd ..
```
The scripts find `indexer/target/release/suix` and `indexer/target/fault/release/suix` (both under
`$CARGO_TARGET_DIR` when you set it). `SUIX=<path>` and `SUIX_FAULT=<path>` override them.

## Run order
```
scripts/done/01-live10.sh
scripts/done/02-kill9.sh
scripts/done/03-netcut.sh        # asks for your password once (sudo), then cuts Wi-Fi for 3 min
scripts/done/04-chunk-compare.sh # makes one 10,000-checkpoint chunk in SUIX_STORE, then compares it
scripts/done/05-offline-read.sh  # needs 04's chunk; asks for sudo once, network off for ~1-2 min
scripts/done/06-cap.sh
```
Run them one at a time (02, 03 and 06 each run live and backfill against the public endpoints).
Keep the Mac awake (`caffeinate -dims scripts/done/06-cap.sh` for the long one).

## The network cut (03, 05) and sudo
- Default on macOS: `NETCUT=wifi`, i.e. `sudo networksetup -setairportpower <wifi-dev> off`, then
  `on` (the Wi-Fi device is found with `networksetup -listallhardwareports`; set `WIFI_DEV=en0` to
  choose). Your whole Mac is offline while it is cut: 180 s in 03, about a minute in 05.
- On Ethernet (Wi-Fi off does not cut you), use `NETCUT=pf`: a pf anchor `com.apple/suix-done` that
  blocks only the two Sui hosts and kills their open connections; removed again at the end.
- sudo is asked once at the start (`sudo -v`) and kept fresh, so the cut and the restore never wait
  on a prompt (R6 needs "no manual step"). If a script is interrupted, its exit trap turns the
  network back on; if that ever fails, run `networksetup -setairportpower en0 on` (or
  `sudo pfctl -a com.apple/suix-done -F all`).
- Each run probes `https://fullnode.mainnet.sui.io` during the cut; "network was cut" is a check.
- `NETCUT=dry` (or `DRY_RUN=1`) prints the commands and cuts nothing; the run then ends `SMOKE`
  with exit 3 (not R6/R4 evidence). It is the default on Linux for 03; 05 on Linux runs `suix read`
  in an empty network namespace (`unshare -rn`).

## Evidence (per script folder)
`run-info.txt` (start and end in UTC+7, duration, binary sha256, commit, knobs, result),
`stdout.txt` (everything printed), `checks.txt` (one PASS/FAIL line per pass rule), `result.txt`,
`coverage-before.json` and `coverage-after.json`, the config used, `control-history.txt`, the suix
logs, and per script: 02 `kills.tsv`, `temp-tries.txt`, `recorded-temp.txt`, `audit-decode.txt`,
`objects-line.txt`; 03 `netcut.txt` (cut times), `streams-lines.txt`, `audit.json`;
04 `verify-chunk.txt`; 05 `netcut.txt`, `read.txt`, `objects-line.txt`; 06 `caps.txt` (one line
per phase: S_i or free bytes, the caps, the time), one log per phase, `blobs-p1.txt`,
`blobs-end.txt`, `partial-watermark.json`, `audit.json`, `audit-final.json`. A rerun moves an older folder to `<folder>.prev-<time>`.
`EVIDENCE_ROOT=<dir>` writes elsewhere (used for trial runs, so they are not committed).

## Pass rules (from plan.md Unit 6)
- 01: exactly 1 range (it starts at L0), `lag_s <= 60`.
- 02: audit `gaps=0 duplicates=0 temps=0 decode_failures=0 link_failures=0`, objects_failed=0, and the
  temp recorded at the last kill is gone after the restart.
- 03: network cut confirmed, live and backfill never restarted by hand, a `streams=1 reason=429`
  line then `streams=N reason=clean` (N >= 2), live `lag_s <= 60`, audit `gaps=0`.
- 04: exit 0, `compared=10000 mismatched=0 missing=0`, `equal + sig_only = 10000` (sig_only > 0 is
  noted for the Architect, not a failure).
- 05: network off, exit 0, `checked=n digest_ok=n link_ok=n-1` (n when file lo-1 exists), n >= 10,000.
- 06: phases P0-P5 + Z in the script header (plan.md "Replan u6-cap" > "06 procedure"): P1 backfill
  stops at its cap after one chunk while live keeps committing past it; P2 the free-space line
  cancels the running chunk and a restart resumes it from its watermark, audit gaps 0; P3 live stops
  at store_max_bytes; P4 live stops at live_min_free_bytes; P5 live refills a 180 s gap with raised
  caps (one range from L0, lag <= 60 s); Z no blob deleted since P1, final audit gaps 0 and
  duplicates 0.

## Knobs (environment; defaults are the real check, smaller values are for trial runs only)
These end the run `SMOKE` (exit 3): 01 `LIVE_SECS` < 600; 02 `KILLS` < 3; 03 and 05 `NETCUT=dry`
or `DRY_RUN=1` (and the Linux auto fallback to dry); 04 `ALLOW_SHORT_CHUNK=1` with n != 10000;
05 `ALLOW_SHORT_CHUNK=1` with n < 10000; 06 `LIVE_ADVANCE_SECS` < 120 or `LIVE_DOWN_SECS` < 180.
- 01: `LIVE_SECS=600`.
- 02: `KILLS=3 KILL_MIN=20 KILL_MAX=120 TEMP_TRIES=100 TEMP_WAIT_SECS=60 SETTLE_SECS=60`.
- 03: `WARMUP_SECS=60 CUT_SECS=180 AFTER_CUT_SECS=300 FAULT_429_SECS=120 RECOVER_MAX_SECS=900 NETCUT WIFI_DEV`.
- 04/05: `SUIX_STORE CHUNK_WAIT_MAX_SECS=5400`; trial only: `CHUNK_LO CHUNK_HI ALLOW_SHORT_CHUNK=1`.
- 06: `BF_BAND=200000000 FREE_DROP=300000000 F_BAND=200000000 LIVE_FREE_DROP=200000000
  G_BAND=3000000000 LIVE_DOWN_SECS=180 LIVE_ADVANCE_SECS=120 START_MIN_FREE=12000000000 WARMUP_SECS=30
  BACKFILL_MAX_SECS=7200 PARTIAL_MAX_SECS=3600 LIVE_STOP_MAX_SECS=2700 LIVE_FREE_MAX_SECS=2700
  REFILL_MAX_SECS=1800 RESUME_SECS=15 RESUME_MIN_FREE=1000000000`. Other than the two smoke knobs
  they change only size and time; every check stays the same.
- All: `FLOOR_TIME` (trial runs: a recent floor keeps backfill chunks small), `SUIX_WORK`,
  `EVIDENCE_ROOT`, `SUIX_BASE_CONFIG`.

## 07-dash.sh (monitoring dashboard)
Done means R1-R10 of `.engineering/work/monitoring-dashboard/spec.md` (plan.md unit 5). Evidence goes to
`.engineering/evidence/monitoring-dashboard/07-dash/` (gitignored). It starts `suix live`, `suix backfill`
and `suix dash --listen $DASH_LISTEN` itself and prints one PASS/FAIL line per requirement (sub-results in
`subchecks.txt`, R2 rounds in `r2-rounds.tsv`). The script header lists every check.
```
scripts/done/07-dash.sh                       # your store (SUIX_CONFIG, default config/suix.toml); stop your live/backfill first
SCRATCH=1 scripts/done/07-dash.sh             # a fresh store under SUIX_WORK instead
SCRATCH=1 SMOKE=1 DASH_LISTEN=127.0.0.1:18790 scripts/done/07-dash.sh   # trial on the Linux box
```
- Your store (`SCRATCH=0`, the default) is guarded. The run refuses with exit 2, starting nothing, while any
  `suix live` or `suix backfill` process runs (pgrep) or the store's watermarks move during a 10 s watch: stop
  yours first and restart them after the run. Your `control.toml` is saved at the start and put back on exit,
  also on Ctrl-C (exit 130): the same bytes, written with `cat`, so a symlink and the permissions stay. A file
  that was missing at the start is removed again. If it was edited outside the script during the run, the
  restore is skipped with a note in the result line (start bytes in `control.orig` in the work folder).
- `DASH_LISTEN` (default `127.0.0.1:8790`): if anything already listens on that port, the run prints FAIL
  naming the port and exits 1 before starting anything. It never picks another port.
- R10 other host: the run prints `curl -m 5 http://<this-mac-ip>:<port>/; echo curl_exit=$?`. Run it on a
  second device while the script runs, save the output, and pass the file as `R10_REMOTE_OUT=<file>` (the
  script waits `R10_REMOTE_WAIT_SECS=600` for it). Without it the run FAILs, except with `SMOKE=1`.
- By hand: the R1 screenshot and the browser journey in
  `.cursor/skills/verify-sui-indexer-core/features/dashboard.md`.
- Knobs: `DASH_OPEN_SECS=600 R1_CHANGES=20 R2_ROUNDS=10 R3_ROUNDS=5`. A smaller value, or `SMOKE=1` (which sets
  `DASH_OPEN_SECS=120` by default), ends the run SMOKE (exit 3). Other knobs: `LAG_FIRE_SECS=70 LAG_CLEAR_MAX_SECS=900
  R8_GAP_SECS=30 WARMUP_SECS=30`; with `SCRATCH=1`, also `SCRATCH_STORE_MAX_BYTES=6000000000
  SCRATCH_BACKFILL_MAX_BYTES=4000000000`, plus `FLOOR_TIME`.

## Cleanup
The scratch stores stay in `SUIX_WORK` so you can inspect them. Remove them when done:
`rm -rf ~/suix-done-check`. Evidence folders stay.

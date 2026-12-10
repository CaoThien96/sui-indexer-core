# Plan: sui-indexer-core (from docs/spec.md 2026-12-09)

Status: draft, waits for H2 (`eng-approve spec sui-indexer-core`). Phase greenfield: Unit 1 is the walking skeleton. Branch: eng/sui-indexer-core (base 6989199).
Rust, one crate `suix` in `indexer/`, Mysten crates pinned by one git rev (start from the `mainnet-v1.85.x` tag matching the servers in spec F1 and F2; toolchain from that rev's rust-toolchain.toml).

## Files
| Path | Unit | What |
| --- | --- | --- |
| indexer/Cargo.toml, indexer/rust-toolchain.toml, indexer/Cargo.lock | 1 | crate, pinned deps (sui-indexer-alt-framework, -store-traits, sui-checkpoint-blob-indexer, sui-types, sui-rpc, zstd, clap, tokio, serde, toml) |
| indexer/src/main.rs | 1 | clap CLI with every subcommand (live, backfill, coverage, read, verify-chunk, floor); unbuilt ones exit 2 "not in this unit". Later units touch only their module |
| indexer/src/config.rs | 1 | suix.toml: store_dir, archive_url, fullnode_url, floor_time, max_streams_cap, start_streams, store_max_bytes (50 GB, total cap = live stop), backfill_max_bytes (47 GB), min_free_bytes (7 GB), live_min_free_bytes (5 GB), control_path |
| indexer/src/store.rs | 1 | FsStore: framework Store + ConcurrentStore; atomic blob put (tmp, fsync, rename, dir fsync), atomic watermark JSON, stale-temp sweep |
| indexer/src/blob.rs | 1 | newtype over stock CheckpointBlobPipeline: process() delegates (same mask by construction), commit() writes via FsStore |
| indexer/src/live.rs | 1 | live Indexer: streaming = fullnode, ingestion = archive; L0 into _suix/state.json; live_bytes counter; live_min_free stop |
| indexer/src/coverage.rs | 1 | fast mode (watermarks + chunks.tsv), JSON and text, lag vs now and vs fullnode GetServiceInfo |
| indexer/src/read.rs, indexer/src/audit.rs | 2 | offline decode + digest + previous-digest chain; coverage --audit [--decode] |
| indexer/src/floor.rs, indexer/src/chunks.rs, indexer/src/backfill.rs, indexer/src/verify.rs | 3 | floor binary search; chunk planner and chunks.tsv; tasked chunk loop; verify-chunk |
| indexer/src/throttle.rs, indexer/src/control.rs, indexer/src/fault.rs | 4 | wrapper IngestionClientTrait (resizable semaphore, AIMD), control.toml reader, fault feature (429 burst, slow write) |
| indexer/src/cap.rs | 5 | store bytes and free space checks; wiring in backfill.rs and live.rs |
| indexer/tests/*.rs, indexer/tests/fixtures/* | each | tests first, per unit |
| config/suix.example.toml, config/control.example.toml | 1 | example config (no secrets) |
| scripts/done/01-live10.sh … 06-cap.sh, scripts/done/lib.sh | 6 | done-check runners writing evidence |
| docs/prototypes.md | P1 | Architect logs P1's answer |

## Order of work
Each unit ends in a check. Tests are written first and must fail before the code exists.

**P1. Prototype, file count (branch eng/proto-file-count, never merged; runs on Thien's Mac in parallel with Unit 1).** Script creates 800k files of 57 KB random bytes (about 46 GB, the most the 50 GB cap can hold) in one directory on the target volume via tmp+rename, then times stat, open+read, readdir of the whole dir, and `du -s`. Check: p99 per op and total times recorded in docs/prototypes.md. Keep C2-A if p99 ≤ 5 ms and readdir of 800k ≤ 60 s; else switch to C2-B (pack files) before Unit 2 and re-open H2 only if the format change alters a risk class (it doesn't: migration is already marked).

**Unit 1. Walking skeleton: one checkpoint in from the live stream, one file stored, one coverage answer out.**
- Tests first (indexer/tests/store.rs, coverage.rs): FsStore put then get returns the same bytes; a put interrupted between write and rename (fault hook) leaves no `<n>.binpb.zst`; stale temps are swept at start and never counted; watermark write is atomic and round-trips Mysten field names; **the stock ObjectStore on LocalFileSystem fails set_committer_watermark** (pins spec F6 and C1-B); range merge of [L0, wm] gives one range; a hole gives a missing range.
- Code: Cargo setup, main.rs stubs, config.rs, store.rs, blob.rs, live.rs, coverage.rs (fast mode), config/suix.example.toml.
- Thien sets project.yaml commands (human-only file): lint `cd indexer && cargo clippy --all-targets -- -D warnings`, typecheck `cd indexer && cargo check --all-targets`, test `cd indexer && cargo test`, build `cd indexer && cargo build --release`.
- Check: `.engineering/check.sh` PASS with those commands; `timeout 60 suix live --config config/suix.example.toml; suix coverage --json` shows one range [L0, hi] with hi − L0 ≥ 200; `/eng-create-verify-skill` updates verify-sui-indexer-core to launch live, wait, and capture coverage; eng-verifier PASS; Thien merges.

**Unit 2. Offline read and audit** (after 1; parallel with 3 and 4).
- Tests first (indexer/tests/read.rs, fixtures = 3 consecutive real checkpoints written by Unit 1, about 300 KB): good chain passes; one flipped byte fails with the checkpoint number; a missing middle file fails; a temp file is reported, not read; two forms of one number (`n.binpb` and `n.binpb.zst`) is a duplicate.
- Check: `cargo test read` PASS; `suix read --lo L0 --hi <wm>` on the Unit 1 store exits 0 with Wi-Fi off.

**Unit 3. Floor, chunk planner, backfill, verify-chunk** (after 1; parallel with 2 and 4).
- Tests first (indexer/tests/chunks.rs): with L0 = 1,000,000 and floor = 975,000 the plan is [990000, 999999], [980000, 989999], [975000, 979999]; a chunk with watermark < hi is resumed before any older chunk; finished chunks come from chunks.tsv only; floor search over a mock timestamp function returns the first cp ≥ floor_time.
- Code: `suix floor` (expects 68,671,061 for 2024-10-14T00:00:00Z, spec F3; UTC chosen by Thien 2026-12-09 22:24 UTC+7), tasked bounded Indexer per chunk (task `bf-<lo>`, reader_interval_ms 60000) on FsStore, chunks.tsv append, `suix verify-chunk`.
- Check: `cargo test chunks` PASS; `suix floor` prints 68671061; one real chunk finishes and `suix coverage` shows [L0 − 10000, live wm] as one range (live running alongside).

**Unit 4. Runtime stream control** (after 1; parallel with 2 and 3).
- Tests first (indexer/tests/throttle.rs, mock IngestionClientTrait with scripted latency and 429s): in-flight never exceeds min(control.max_streams, max_streams_cap); control value 8 → 2 takes effect within 10 s; control value 20 with cap 8 is clamped to 8 and logged; a 429 halves concurrency; 500 clean fetches add 1; at 1 with continued 429s it pauses 60 s; `paused = true` drains to 0 in flight.
- Code: throttle.rs wraps `sui_rpc::Client` for archive calls in live (gap fill) and backfill; framework ingest concurrency = Fixed(max_streams_cap); log line `streams=<n> reason=<429|clean|control|cap>` on each change. fault.rs under `--features fault`: control keys `fault_429_secs` (synthesizes gRPC Unavailable with an HTTP 429 message, the shape seen in old spec M6) and `fault_slow_write_ms` (sleep between temp write and rename).
- Check: `cargo test throttle` PASS; a 5-min real backfill run with control edits 4 → 2 → 8 shows the matching `streams=` lines and never above 8.

**Unit 5. Disk cap** (after 3 and 4).
- Tests first (indexer/tests/cap.rs): store bytes = sum(chunks.tsv) + live_bytes + partial chunk files; at or over backfill_max_bytes → no new backfill chunk starts; free < min_free_bytes → the running chunk is cancelled and its watermark is committed; live keeps committing past backfill_max_bytes; at or over store_max_bytes (50 GB) or free < live_min_free_bytes → live exits 0 with log `live stopped: disk`; nothing is deleted (no pruning).
- Check (scaled-down caps, same ratio as 47/50 GB): `backfill_max_bytes` = current store bytes + 1.5 GB and `store_max_bytes` = current store bytes + 3 GB (band of 1.5 GB, larger than one chunk of about 1 GB, so the running chunk cannot overshoot the live stop), backfill runs one or two chunks then exits with `cap reached`; live keeps advancing (coverage live hi grows over 2 min after); raising the cap and restarting backfill resumes the same partial chunk from its watermark (log shows `resume bf-<lo>` from <wm+1>); `suix coverage --audit` shows no gap inside stored ranges. Then live runs on until it reaches store_max_bytes and exits with `live stopped: disk`; after raising store_max_bytes and restarting, live refills the gap from the archive and `suix coverage` shows one contiguous range.

**Unit 6. Done-check runners and evidence on Thien's Mac** (after 5). Each script writes `.engineering/work/sui-indexer-core/evidence/<NN>-<name>/` with stdout, the coverage JSON before and after, and start/end times in UTC+7. Build with `--features fault` for 02 and 03 only.
- 01-live10.sh: fresh store dir; start `suix live`; sleep 600; `suix coverage --json`. Pass: exactly 1 range, lag_s ≤ 60.
- 02-kill9.sh: with live and backfill running: 3 times sleep random 20 to 120 s then `kill -9` both and restart; once more with `fault_slow_write_ms = 3000`, poll until a `*.tmp-*` file exists, `kill -9`, record its name, restart. Then `suix coverage --audit --decode`. Pass: gaps 0, duplicates 0, temps counted 0, decode or digest failures 0, and the recorded temp is gone.
- 03-netcut.sh (test build, `--features fault`, accepted by Thien 2026-12-09 22:24 UTC+7): with live and backfill running: cut the network for 180 s (`networksetup -setairportpower <wifi-dev> off`, then on; or unplug Ethernet; fallback a pf anchor blocking the two hosts, needs sudo) and log the times; after 5 min, set `fault_429_secs = 120`; wait until `suix coverage` lag ≤ 60 s or 15 min max. Pass: no manual step, gaps 0, the log shows streams halving to 1 and recovering, and live lag back ≤ 60 s.
- 04-chunk-compare.sh: take the newest finished chunk from chunks.tsv (10,000 checkpoints); `suix verify-chunk --lo <lo> --hi <hi>`. Pass: compared 10000, equal 10000, mismatched 0, missing 0. Costs about 10,000 archive fetches at 2 streams (~15 to 20 min, estimate).
- 05-offline-read.sh: network off (same method as 03); `suix read --lo <lo> --hi <hi>` over the same chunk (≥ 10,000). Pass: exit 0, `checked=10000 digest_ok=10000 link_ok=9999` (the first link checks against lo − 1 when that file exists).
- 06-cap.sh: the Unit 5 check as a script (proof for R7).
- Check: all six PASS; eng-verifier writes verify-report.md from the evidence folder.

## Parallel units
- After Unit 1: Units 2, 3 and 4 in parallel (disjoint files: read.rs+audit.rs; floor.rs+chunks.rs+backfill.rs+verify.rs; throttle.rs+control.rs+fault.rs; each with its own tests file). main.rs subcommand stubs land in Unit 1 so no unit edits main.rs except to replace its own stub line. Max 3.
- P1 runs on Thien's Mac in parallel with Unit 1.

## Risks
- Tasked chunks need the main pipeline's reader watermark on FsStore (lib.rs:95-111); if the framework refuses a tasked run below a fresh live watermark, Unit 3 fails early. Fallback: run each chunk as an untasked indexer on a separate watermark key (same FsStore, pipeline name `checkpoint_blob_bf_<lo>`).
- Stock fullnode stream after a 3-min cut: the framework should fall back to archive gap fill (spec Flow 1); not yet run. Unit 6 03 is the proof.
- Build on Thien's Mac: about 5.8 min and 4.2 GB peak on the box (old spec M15); Mac numbers unverified.
- P1 may force pack files (C2-B), which adds a reader for later consumers.
- Archive policy can tighten at any time (spec Concerns). Nothing stored is lost; backfill pauses.

## Proof
Unit 6 evidence folder plus verify-report.md; `.engineering/check.sh` PASS; `suix coverage --json` at hand-off.

## Rollback
Before users: revert the PR or delete the branch. Stop processes with `launchctl bootout` (or Ctrl-C). The store dir is data, not code: keep it; removing it throws away fetched checkpoints and is Thien's call. No shared system state is changed (no DB, no service outside the Mac).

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


## Replan 1 (2026-12-10 13:25 UTC+7, Eng Architect; run sui-indexer-core-20261209; replans 1 of 1)

Trigger: PR #5 (head 3d4fc0f) CI run 48479182713 failed all four checks (lint, typecheck, test, build) after three fix rounds. Evidence is read from `gh run view 48479182713 --log-failed` and from experiments in /tmp copies on the box (nothing in the repo was changed).

### Attacked premise
The two fixes (round 3: `-march=x86-64` for C; the proposed next one: `CXXFLAGS=-include cstdint`) both assume "we must compile librocksdb-sys on every CI run and every machine". That premise is false for this product. `suix` uses exactly two items from the crate that pulls RocksDB in: the 2-field struct `CheckpointBlob` and the `process()` of `CheckpointBlobPipeline` (indexer/src/blob.rs:9-10, 23, 31, 41-42, 52; indexer/tests/live_bytes.rs:8). `commit()` is ours (blob.rs:67-93). The only path to RocksDB is `suix -> sui-checkpoint-blob-indexer -> sui-storage -> typed-store -> rocksdb -> librocksdb-sys` (`cargo tree -i librocksdb-sys`), and sui-storage is used by that crate only for its unused `checkpoint_bcs` pipeline (handlers/checkpoint_bcs.rs:14-15). We carry about 1 M lines of C++ (and 156 crates) for about 45 lines of Rust.

### Verified failure chain (two separate faults, one cause: native code built from source on a floating image)
1. CI image: `ubuntu-latest` is now ubuntu-26.04 (log "Set up job": `Image: ubuntu-26.04`, `Version: 20261129.15.1`).
2. AVX2 fault (C, mysten-mldsa-native-rs): that image installs the amd64v3 apt variant, so gcc defaults to `-march=x86-64-v3` (actions/runner-images#15409, open). mldsa refuses to compile C with `__AVX2__` defined (registry mysten-mldsa-native-rs-0.2.0/src/single_level_x86_64.c:31, an `#error`; it is a build-time refusal, not a runtime crash). Fixed by round 3: in this run mldsa compiles (log line 1192 `Compiling mysten-mldsa-native-rs`, no error after it). Keep indexer/.cargo/config.toml as is.
3. GCC 15 fault (C++, librocksdb-sys 0.16.0+8.10.0): the image's default compiler is gcc/g++ 15.2.0 (image readme Ubuntu2604-Readme.md: `g++ 4:15.2.0-5ubuntu1`; the failing command is plain `c++`). `rocksdb/db/blob/blob_file_meta.h:28:7: error: 'uint64_t' has not been declared ... 'uint64_t' is defined in header '<cstdint>'` (log line 1411). The header includes <cassert> <iosfwd> <memory> <string> <unordered_set> and not <cstdint> (registry librocksdb-sys-0.16.0+8.10.0/rocksdb/db/blob/blob_file_meta.h:7-14). Four translation units failed in the visible output (blob_file_meta.cc, write_batch_base.cc, trace_record.cc, trace_record_result.cc); the cc crate stops at the first failures, so more may exist (unverified).
4. The round-3 flag does not touch this: `CFLAGS_x86_64_unknown_linux_gnu` is C only. The failing `c++` line has `-msse2` and no `-march`, and the log shows `CXXFLAGS_x86_64_unknown_linux_gnu = None` (log lines 1605, 2385-2388).
5. Blast radius: `.engineering/check.sh` runs lint, typecheck, test and build; each one re-runs the librocksdb-sys build script and fails there (4 x `failed to run custom build command for librocksdb-sys`, no other crate). Final: FAIL lint, typecheck, test, build (log lines 11898-11901); wall time 05:23:38 to 05:55:11 UTC (about 31.5 min), of which about 5 to 6 min per stage is the RocksDB C++ compile (e.g. 05:25:55 to 05:31:10).
6. The other native crates all build on 26.04 with the round-3 flag: ring, zstd-sys, blst, clear_on_drop, secp256k1-sys, mldsa compile in every stage with no failure (log lines 806-1192, 6051-6395, 8979-9363).
7. Not reproducible on the box: box gcc is Debian 14.2.0 and compiles blob_file_meta.cc (`c++ -std=c++17 -fsyntax-only` rc 0); no gcc 15 or docker is available. So "gcc 15 is the trigger" rests on the image readme plus the log's own error, not on a local repro (unverified locally).

### Options considered
| Option | Evidence | Criteria (in order: builds on every target we run, fewest native deps, no change to stored bytes, spec impact, cost) | Verdict |
| --- | --- | --- | --- |
| (a) Drop sui-checkpoint-blob-indexer; own the 2-field struct and the mask (about 30 lines, same pinned rev) | Experiment /tmp/suix-a2: `cargo check --all-targets` passes; clippy and the 16 existing tests pass (after the live_bytes.rs edit below); Cargo.lock 829 -> 673 packages, 0 added, 0 version moves, 156 removed (librocksdb-sys, rocksdb, typed-store, sui-storage, sui-config, sui-keys, ...); no C++ build script left among ring, blst, secp256k1-sys, clear_on_drop, zstd-sys, mldsa. Differential test (/tmp/suix-o/indexer/tests/oracle.rs, stock `CheckpointBlobPipeline` vs the copied mask on real archive checkpoints 68,671,061, 100,000,000, 150,000,000, 354,334,263-265): all 6 byte-equal (336,059; 211,250; 74,938; 363,107; 285,591; 440,174 bytes). | Removes the whole class of C++ breakage, not one instance; also removes about 5 min per CI stage and RocksDB's compile RAM on a 16 GB Mac; stored bytes unchanged | **chosen** |
| (b) Keep the deps, add `CXXFLAGS_x86_64_unknown_linux_gnu="-include cstdint"` (plus `-march=x86-64`) | Same error class would be silenced for the 4 visible files; the real set of broken files is unknown (cc stops at the first failures) | Third patch on the same premise; the next image or Xcode update can break RocksDB 8.10 again; the flag only applies to Linux x86_64 | rejected; wins only if (a)'s differential test finds a mismatch (it did not) |
| (c) Thien pins `runs-on: ubuntu-24.04` | Fixes both faults at once by going back to gcc 13 and baseline apt (#15409 lists 24.04 as unaffected). Not tested: no 24.04 runner here, and gcc 13 on RocksDB 8.10 is unverified | Cheapest; but it keeps 156 crates and RocksDB in the tree, the human-owned workflow must change, and `ubuntu-24.04` is a dated image | runner-up. Wins if Thien wants CI green today with zero code or spec change, or if a later unit needs sui-storage or typed-store (for example the `checkpoint_bcs` pipeline or a RocksDB-backed index). Optional hygiene diff for Thien, not required by (a) (below) |

Winner: **(a)**, because it is the only option that removes the cause (native C++ we do not use) instead of the symptom, and it is measured: builds, tests pass, bytes equal on real data.

### Impact
- Spec (H2): behavior, risk classes (new-architecture, migration, security) and risk_tier high do not change. Text that becomes stale: spec.md:41 (option A says "the stock blob processor and mask"; should say "a copy of the stock blob processor's field mask, same pinned rev, proven byte-equal on real checkpoints") and spec.md:57 ("stock merge_from mask" is still true for merge_from; the mask is copied). spec.md:18 (F6) and spec.md:96 (layout) stay true. By our rule any spec.md edit voids H2, so the decision for Eng Lead and Thien is: (i) same treatment as N2 (spec.md:78): record it in decisions.tsv now and fix spec.md:41 and :57 in one alignment PR at the next spec change, or (ii) a 3-line spec PR (:41, :57, :78) merged by Thien before the code PR. I recommend (i) because the stored bytes, watermark names and every check are unchanged; (ii) is the strict reading. I did not edit spec.md.
- Thien's Mac (Apple Silicon, where P1 and the done checks run): RocksDB is not needed there either, so (a) is neutral-to-better: no 5 min C++ compile, no RocksDB compile RAM (plan Risks line "5.8 min and 4.2 GB peak" was measured with it), no Xcode-clang exposure. Whether RocksDB would have built on the Mac was never run (unverified); (a) makes the question moot. `CFLAGS_x86_64_unknown_linux_gnu` is a Linux x86_64 key and has no effect on aarch64-apple-darwin; mldsa and the other C crates stay.
- Remaining risk: the C crates (ring, blst, secp256k1-sys, clear_on_drop, zstd-sys, mldsa) are still built from source. They all compiled on 26.04 in this run, so the first CI run after (a) is expected green; if it shows a new native failure, stop and choose (c) instead of a fourth flag.

### Next BUILD unit: Unit 1b, drop the RocksDB-carrying crate (small; before any Unit 2/3/4 work)
Files:
- indexer/Cargo.toml: delete the `sui-checkpoint-blob-indexer` line (19); add `prost = "0.14"` (same minor sui-rpc uses, needed for `encode_to_vec`). Do not change any rev.
- indexer/Cargo.lock: let cargo prune it (`cargo metadata` or `cargo check`, not `cargo update`). Expected: 829 -> 673 packages, nothing added, no version changed. If anything moves, stop and report.
- indexer/src/blob.rs: add `pub struct CheckpointBlob { pub sequence_number: u64, pub proto_bytes: Vec<u8> }`; add the mask as a `static MASK: LazyLock<FieldMaskTree>` with the same 9 paths, in the same order, as handlers/checkpoint_blob.rs:36-67 at the pinned rev; `process()` = `rpc::v2::Checkpoint::merge_from(checkpoint.as_ref(), &MASK)` then `encode_to_vec()`; keep `const NAME: &str = "checkpoint_blob"` (it names the watermark file, spec F6 and C2). Drop the `stock` field. Update the module doc (blob.rs:1-3).
- indexer/tests/live_bytes.rs: import `suix::blob::CheckpointBlob`; remove the `.into()` at line 20 (clippy useless_conversion, only because the field type is now Vec<u8>). No assertion changes.
- indexer/tests/blob_mask.rs plus indexer/tests/fixtures/cp_150000000.binpb (74,938 bytes, written once by the stock crate through the /tmp/suix-o oracle build, sha256 recorded in run.log): decode the fixture to `rpc::v2::Checkpoint`, convert with `Checkpoint::try_from(&proto)`, run `BlobPipeline::process`, assert the output equals the fixture bytes. (Unverified: that `Checkpoint::try_from` accepts the masked proto as is; if not, store the archive's GetCheckpoint response for that checkpoint as the input fixture and the stock output as the expected file.) It fails if any of the 9 mask paths is dropped (it cannot catch an extra path; the one-off oracle below covers that).
- docs/plan.md files table lines 9 and 13 (not spec): say "own copy of the stock mask" instead of "stock CheckpointBlobPipeline".
- Not touched: indexer/.cargo/config.toml (mldsa still needs it: `cargo tree -i mysten-mldsa-native-rs` shows suix -> sui-indexer-alt-framework/sui-types -> fastcrypto-pq -> mldsa), .github, spec.md, project.yaml.

Done check (all from /workspace/wt/eng-sui-indexer-core, toolchain 1.98.1 from indexer/rust-toolchain.toml):
1. `cd indexer && cargo tree -i librocksdb-sys` prints `error: package ID specification `librocksdb-sys` did not match any packages`; `grep -c '^name = ' Cargo.lock` prints 673.
2. `.engineering/check.sh`: lint, typecheck, test, build all PASS (clippy with `-D warnings`; `cargo test` shows the 16 existing tests plus `blob_mask` passing).
3. One-off oracle, not committed: in a /tmp copy of the pre-1b tree (3d4fc0f) run `cargo test --test oracle -- --nocapture` with /tmp/suix-o/indexer/tests/oracle.rs (stock process vs the copied mask, real archive checkpoints, needs network). Expect `cp 68671061: 336059 bytes equal` and equal lines for 100000000, 150000000 and three recent checkpoints, `test result: ok. 1 passed`. Save the output in .engineering/work/sui-indexer-core/evidence/1b-oracle.txt.
4. Unit 1's own check still holds: `timeout 60 suix live --config config/suix.example.toml` then `suix coverage --json` shows one range with hi - L0 >= 200 (verify skill verify-sui-indexer-core).
5. After the push, PR #5 eng-checks goes green: `gh run view <id> --log | grep -c librocksdb` prints 0 and the run ends `RESULT: PASS` apart from the gate lines.
6. Fix budget: this is a replan unit, not a fix round (replans 1 of 1; fix rounds after replan 1 of 1 per project.yaml caps). If check 5 shows a new native-crate failure, do not patch flags: escalate with option (c).

Optional hygiene for Thien (human-owned file, not required by (a), not applied by me): in .github/workflows/eng-checks.yml line 11
```diff
-    runs-on: ubuntu-latest
+    runs-on: ubuntu-24.04
```
It stops the next image change (#15409 is still open) from surprising CI, and the `-march` key in indexer/.cargo/config.toml then becomes redundant but harmless.

# Spec: sui-indexer-core, durable raw-checkpoint indexer (from docs/intent.md 2026-12-09, origin/main 6989199)

Status: draft for H2. Author: Eng Architect, 2026-12-09 UTC+7. Phase: greenfield (project.yaml), so this spec is short and Unit 1 is a walking skeleton.
Old draft for the superseded intent: /workspace/projects/.wip-sui-indexer-core-20261209/files/docs/spec.md (cited as "old spec Mxx" for measurements only).

risk_tier: **high** (one-way stored format plus a months-long backfill against a public good; correctness is the product). project.yaml default is medium; this spec raises it.

## Facts this spec rests on (re-verified 2026-12-09 20:51 UTC+7 unless marked)
- F1. Archive: `GetServiceInfo` on archive.mainnet.sui.io:443 returns `lowestAvailableCheckpoint 0`, `checkpointHeight 354085995`, server `sui-kv-rpc/1.85.3` (`node /tmp/ckpt-node/svcinfo.mjs archive.mainnet.sui.io:443`).
- F2. Full node: same call on fullnode.mainnet.sui.io:443 returns `lowestAvailableCheckpoint 348896638`, height `354085996`, `sui-node/1.85.3`: about 5.19M checkpoints, about 14.5 days at 4.15 cp/s.
- F3. Floor: binary search over archive `GetCheckpoint` (mask `summary.timestamp`, 26 calls, `node /tmp/ckpt-node/floor.mjs`): first checkpoint at or after 2024-10-14 00:00:00 UTC+7 is **68,568,203** (ts 2024-10-13T17:00:00.035Z; previous 16:59:59.835Z). At 00:00 UTC it is 68,671,061. About 285.5M checkpoints lie between the floor and the tip.
- F4. Archive rate (old spec M26, M27, M29): full read mask, 8 streams = 19.5 to 19.8 cp/s with 0 HTTP 429 in fresh runs; a 5th long run in 30 min drew 365 HTTP 429 retries. 32 streams = 21% 429 (old spec M6). Latency-bound, about 400 ms per request at 8 in flight.
- F5. Size (old spec M24, M25): zstd-3 Mysten blob 58.7 KB/cp over all history, **57.4 KB/cp since 2024-10-14**, recent era 96.3 KB/cp (300-cp window, 2026-12). Estimate: 16.4 TB from the floor to the tip.
- F6. Mysten framework at sui 835949e7 (/tmp/indexer-alt/sui):
  - `IngestionClientTrait { chain_id, checkpoint, latest_checkpoint_number }` is public (crates/sui-indexer-alt-framework/src/ingestion/ingestion_client.rs:61-67); `sui_rpc::Client` implements it with the full mask (ingestion/rpc_client.rs:23-62). Fetch errors (429 included) are retried forever with exponential backoff (ingestion_client.rs:377-410, 466-471).
  - Adaptive ingest concurrency defaults to initial 1, max 500 and is driven by subscriber backpressure, not by 429s (ingestion/mod.rs:196-214, 321-330).
  - Tasked indexers keep a separate `pipeline@task` watermark for a bounded range (lib.rs:82-111).
  - `CheckpointBlobPipeline` writes `<n>.binpb[.zst]` from a fixed field mask (summary, signature, contents, tx, effects, unchanged_loaded_runtime_objects, events, objects as BCS) via `rpc::v2::Checkpoint::merge_from` (crates/sui-checkpoint-blob-indexer/src/handlers/checkpoint_blob.rs:34-136). `--local-ingestion-path` reads that layout back (old spec M30: 6,000 cp in 2.3 s, needs `0.binpb.zst` and `_metadata/watermarks/checkpoint_blob.json`).
  - The stock object-store watermark writes with `PutMode::Update` (crates/sui-indexer-alt-object-store/src/lib.rs:121-139), and `object_store` 0.13 `LocalFileSystem::put_opts` returns NotImplemented for `PutMode::Update` (registry object_store-0.13.0/src/local.rs:332-337). So the stock blob indexer with `--path` should fail its first watermark commit (**code reading, not run**; Unit 1 test confirms).
  - `LocalFileSystem` writes a blob to `<path>#<k>` then renames it into place, with no fsync (local.rs:347-366, 799-822). A `kill -9` can't leave a partial `<n>.binpb.zst`; a power cut can (not covered by the done check).

## Requirements
- R1. Live: follow mainnet from the tip at first start (L0) onward; lag of the highest contiguous stored checkpoint to the tip at most 60 s in steady state.
- R2. Backfill: fill [floor, L0 − 1] newest to oldest, floor = first checkpoint with timestamp at or after `floor_time` (default 2024-10-14T00:00:00+07:00, cp 68,568,203, F3), as a background process.
- R3. Store every checkpoint in full, once, as the chain published it: canonical BCS of summary, signature, contents, transactions, effects, events and objects, in Mysten's blob format, readable offline.
- R4. Coverage report: stored ranges, missing ranges in [floor, live high], counts, bytes, lag. A fast mode (watermarks) and an audit mode (files on disk, decode and digest check).
- R5. Crash safety: after `kill -9` at any point, restart resumes from committed watermarks; no gap, no duplicate, no partial or unreadable checkpoint is ever counted as stored.
- R6. Error recovery: network cut and archive 429 bursts recover by themselves; live gap refill uses the archive.
- R7 (D9). Disk cap: `store_max_bytes` and `min_free_bytes`; reaching either stops backfill safely (watermark committed, resumable); live keeps running until `live_min_free_bytes`, then stops cleanly and refills the gap from the archive on restart.
- R8 (D10). Backfill stream count adjusts at run time between 1 and `max_streams_cap` (config, default 8): automatic on 429s and an operator value in a control file re-read every 10 s; never above the cap.
- R9 (D8). Live tip from `fullnode.mainnet.sui.io:443`, archive URL and full node URL configurable.
- R10. No decoded tables, no Postgres, no paid source.

## Options considered

### C1. Engine
Criteria, in order: crash correctness we don't have to invent; offline readability by later Sui tooling; runtime stream control; disk cap; build and run on a 16 GB Mac.

| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: Rust binary `suix` on the Mysten framework as a library: our `FsStore` (framework `Store`/`ConcurrentStore` over a local dir), the stock blob processor and mask, a throttled `IngestionClientTrait` wrapper around `sui_rpc::Client` | Watermarks, ordering, retries, live streaming and gap fill are Mysten's tested code (F6). Same blob format as `--local-ingestion-path`. The wrapper sees every fetch result, so it can cut concurrency on 429 (the framework's adaptive mode can't, F6). Build measured at 5.8 min and 4.2 GB peak on the box (old spec M15) | About 600 to 900 lines we own. Framework churn: pin the git rev; upgrades are deliberate | **chosen** |
| B: Stock `sui-checkpoint-blob-indexer --path` plus a shell or Python supervisor | Zero indexer code | Local-FS watermark uses `PutMode::Update`, which `LocalFileSystem` does not implement (F6, code reading). Concurrency fixed per process, so changing streams means restarting a chunk. No disk cap. Also runs `epochs` and `checkpoint_bcs` pipelines we don't need (main.rs:186-200) | runner-up: wins if Unit 1 shows `--path` commits watermarks fine **and** per-chunk restarts are accepted for stream changes |
| C: Own fetcher from scratch (Rust `sui-rpc` or Node `@mysten/sui`) with its own store | Full control (native descending, packing) | We would write retries, reconnect, gap fill and watermarks ourselves, which is exactly where crash bugs live | rejected; reconsider only if the framework blocks a needed hook |

### C2. Stored format and layout
Criteria: byte fidelity; later Sui tooling reads it unchanged; crash-safe writes; file count on a Mac disk.

| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: One file per checkpoint, `<root>/<n>.binpb.zst` (zstd level 3), flat, Mysten layout plus `0.binpb.zst` and `_metadata/watermarks/` | `--local-ingestion-path` replays it with no code (old spec M30). One path per number makes "exactly once" structural. Atomic per-file rename | About 17M files per TB at 57.4 KB/cp (F5). Flat-directory behaviour at that count on APFS is **unverified** (prototype P1) | **chosen** |
| B: Pack files of 10,000 checkpoints plus an index, sealed by rename | About 1,700 files per TB. Cheap `du` and backup | Needs our own reader (a custom `IngestionClientTrait`) for every later consumer; a torn pack loses up to 10,000 checkpoints until rewritten | runner-up: wins if P1 shows flat-directory ops above 5 ms p99 or a filesystem limit below the cap's file count |
| C: Blobs in SQLite or RocksDB | One file, transactional | Not readable by Sui tooling; one corruption touches everything; compaction RAM on 16 GB | rejected |

### C3. What "exactly as the chain published it" means
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: Canonical BCS fields re-encoded by the stock `merge_from` mask (F6), proven by digests: summary digest, contents digest in the summary, tx digests, and the previous-checkpoint digest chain | Same path for live (stream) and backfill (archive). Digests make corruption detectable offline. BCS is canonical, so re-encoding is lossless for these fields | Server-only extras (JSON, balance changes) are not kept; they are derivable from BCS (old spec F12) | **chosen** |
| B: Keep the server's proto bytes as received (tee in the ingestion client) | Literally "as received" | Live checkpoints arrive over the stream and bypass the ingestion client (old spec C10-B), so two code paths; server proto carries server-version-specific fields | runner-up: wins if the Unit 6 chunk compare finds a canonical field that differs after re-encoding |

### C4. Process topology
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: Two OS processes on one store dir: `suix live` (untasked pipeline `checkpoint_blob`) and `suix backfill` (tasked chunks `checkpoint_blob@bf-<lo>`) | The disk cap stops backfill by exiting it; live is untouched. A backfill crash can't stall live. Distinct watermark files, so no shared writes | Two processes to start (one launchd plist each, or one wrapper script) | **chosen** |
| B: One process, two `Indexer` instances | One thing to run | A panic or OOM in backfill kills live; cap stop needs in-process cancellation of one indexer | runner-up: wins if launchd-managed two processes prove fragile on the Mac |

### C5. Backfill order and stream control
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: Chunks of 10,000 checkpoints scheduled newest to oldest ([L0 − 10,000·(k+1), L0 − 10,000·k − 1], clipped at floor), ascending inside a chunk; one chunk at a time; throttle wrapper with a resizable semaphore, AIMD (+1 after 500 clean fetches, halve on any 429 or fetch error, 60 s pause at 1), ceiling = min(control-file value, `max_streams_cap`); framework ingest concurrency fixed at the cap | Newest history lands first. A chunk is about 8.5 min at 19.65 cp/s, so cap overshoot is at most one chunk (about 1 GB at 96 KB/cp). Chunk size equals the done-check chunk. Stream changes apply within 10 s without restart | 28,550 chunk watermark files over the full range; ~1 s startup per chunk | **chosen** |
| B: Framework adaptive concurrency {min 1, max cap}, restart to change | No wrapper code | Not 429-aware (F6): it would keep hammering the archive at the cap while retries pile up | rejected |
| C: Several chunks in parallel, 1 to 2 streams each | Stream count = chunk count | More holes at any moment; more partial chunks after a cap stop | runner-up: wins if a single chunk can't fill 8 streams |

Every choice above is logged in docs/decisions.tsv.

## Design

### Data on disk (`store_dir`, configurable, local disk per D9)
- `<n>.binpb.zst`: one checkpoint, C2-A, C3-A. Written by `FsStore`: write `<n>.binpb.zst.tmp-<pid>-<rand>`, fsync, rename, fsync the dir every 1 s batch. A name with `.tmp-` is never counted; `suix` deletes stale temps at start.
- `0.binpb.zst`: genesis checkpoint, fetched once (needed for chain id by `--local-ingestion-path`, old spec M30).
- `_metadata/watermarks/checkpoint_blob.json` (live) and `checkpoint_blob@bf-<lo>.json` (chunks): the framework's watermark JSON, written atomically (temp, fsync, rename). Mysten-compatible field names.
- `_suix/state.json`: `chain_id`, `l0`, `floor`, `floor_time`, written once (L0 at first live start; floor by binary search, F3).
- `_suix/chunks.tsv`: one row per finished chunk: lo, hi, bytes, finished_at. Append-only, fsync per row.
- `_suix/live_bytes`: live's committed byte counter, rewritten atomically every 60 s.
- `control.toml` (next to the config): `max_streams`, `paused`. Re-read every 10 s.

### Flow
1. `suix live`: framework `Indexer<FsStore>`, one concurrent pipeline (blob processor, FsStore committer). Streaming client = full node (D8); ingestion client = archive via the throttle wrapper (gap fill, catch-up after a cut). First start: `--first-checkpoint` = current tip, stored as L0; later starts resume from the watermark. Stops cleanly when free space < `live_min_free_bytes` (default 20 GB).
2. `suix backfill`: loop: read state; next chunk = newest chunk not in chunks.tsv (a partial chunk resumes from its watermark); check cap (store bytes = sum(chunks.tsv) + live_bytes + partial chunk bytes) and free space; if over, log `cap reached` and exit 0 with code `CAP` in the log; else run a tasked bounded `Indexer` over the chunk, append to chunks.tsv when its watermark = hi. A free-space watchdog cancels the running chunk mid-way only if free < `min_free_bytes` (graceful shutdown commits the watermark).
3. Seam: live owns [L0, ∞); backfill owns [floor, L0 − 1]. The first chunk's hi is L0 − 1 by construction, so the seam is one boundary with no overlap. Coverage checks contiguity across it.
4. `suix coverage [--audit] [--json]`: fast mode merges live [L0, live wm] with each chunk [lo, wm] and prints stored and missing ranges in [floor, live wm], counts, store bytes, live lag (watermark `timestamp_ms_hi_inclusive` vs now and vs full node `GetServiceInfo`). Audit mode lists files, flags numbers inside a "stored" range with no file, stray temps, duplicates of the same number in other forms, and with `--decode` decodes and digest-checks each.
5. `suix read --lo --hi`: offline only (no network client is built): decode every file, recompute digests, check `summary.previous_digest` = digest of n − 1. Exit 1 on any failure.
6. `suix verify-chunk --lo --hi`: re-fetch each checkpoint from the archive through the same wrapper (2 streams), re-encode with the same mask, compare bytes to the decompressed stored file; print compared, equal, mismatched, missing.
7. `suix floor`: binary search for the floor (F3 method), cached in state.json.

### Pattern followed
Mysten's indexer framework (pipelines plus committed watermarks; tasked indexers for ranges) and Mysten's checkpoint-blob layout (sui-checkpoint-blob-indexer), with a local store that commits atomically instead of the object-store watermark path that local disks can't honour.

### Disk cap: what it means for coverage (estimates from F5)
Live alone writes about 4.15 cp/s × 96 KB ≈ **34 GB/day, about 1 TB/month** (recent-era size; varies 21 to 96 KB/cp by era). Backfill writes about 97 GB/day at 8 streams. History covered by the space left after live:

| Space for backfill | Checkpoints (57.4 KB avg) | Recent chain time covered (newest first) | Backfill time at 8 streams |
| --- | --- | --- | --- |
| 0.5 TB | ~8.7M | ~2 to 3.5 weeks | ~5 days |
| 1 TB | ~17M | ~1 to 1.6 months | ~10 days |
| 2 TB | ~35M | ~1.6 to 3.2 months | ~20 days |
| 16.4 TB | ~285.5M | to the floor (F3) | ~168 days |

So on a laptop disk the cap, not the floor, sets coverage: backfill stops within days, and live then eats about 1 TB/month until `live_min_free_bytes`.

## Risk classes
- [x] new-architecture: new service (`suix`), new local store, Mysten framework as a dependency, two long-running processes.
- [x] migration: a backfill of ~285.5M checkpoints and a fixed stored format that later consumers will read; redoing it costs months.
- [x] security: untrusted input from two public endpoints written to disk; mitigated by digest checks (C3-A) and numeric file names only; no secrets, no auth.
- [ ] money: not touched. No paid source, no spending in code; disk is Thien's own (intent Constraints).
- [ ] public-api: not touched. No API, no CLI or schema for other teams (intent Non-goals); the on-disk format is an internal contract and is covered under migration.

risk_tier: high (see top). H2 required: `eng-approve spec sui-indexer-core` by Thien.

## Out of scope
- Decoded tables, Postgres, token pages, any consumer (intent Non-goals).
- Backfill older than the floor; paid buckets; own full node; multiple IPs.
- Power-loss durability beyond fsync-before-rename (not in the done check; audit mode detects damage).
- Production storage (D9 later).

## Done means
Run on Thien's Mac; outputs saved under `.engineering/work/sui-indexer-core/evidence/` (plan.md Unit 6 has the scripts):
- R1: 10-min live run, then `suix coverage --json` shows exactly one range [L0, hi] and lag ≤ 60 s.
- R5: 3 random `kill -9` plus 1 while a temp blob exists; after restart `suix coverage --audit --decode` shows 0 gaps, 0 duplicates, 0 temps counted, 0 decode or digest failures.
- R6: 3-min network cut and an injected 429 burst (fault feature, see Concerns); `suix coverage` shows 0 gaps after recovery with no manual step.
- R2, R3: one 10,000-checkpoint backfill chunk, then `suix verify-chunk` prints compared 10000, equal 10000, mismatched 0, missing 0.
- R3, R4: network off, `suix read` over ≥ 10,000 stored checkpoints exits 0 with every digest and previous-digest link checked.
- R7, R8: cap test and stream test in plan.md Unit 5 and Unit 4 (logs plus coverage).

## Concerns flagged
- **Public good (F4, intent Risks):** months of load on archive.mainnet.sui.io, whose docs steer bulk backfill to the paid bucket. Mitigated by the AIMD throttle, the 8-stream cap, and in practice by the disk cap (backfill stops in days on a local disk).
- **Full node "testing only" (D8, carried):** one stream at about 4 cp/s for a single-user tool.
- **429 burst in the done check is injected, not real.** Making the real archive return 429s means overloading a public good on purpose. The fault feature returns the same error shape seen in prior runs (gRPC Unavailable wrapping an HTTP 429, old spec M6) from inside the wrapper, compiled only with `--features fault`. Real 429 handling is the framework's transient retry (F6), seen working in old spec M29.
- **File count (C2):** about 17M files per TB in one directory; P1 measures it before the format is fixed.
- **Local disk fills (R7):** live keeps writing about 1 TB/month after backfill stops (estimate). Live then stops at `live_min_free_bytes`; Thien chooses the cap and the volume (Open questions).
- **Unverified:** stock local-FS watermark failure (F6, code reading); tasked chunk next to the live pipeline on our store; build time and RAM on Thien's Mac (old spec M21 extrapolation); APFS speed for flat directories; fullnode stream recovery after a 3-min cut (framework falls back to the ingestion client, not yet run here).
- Security and privacy: public chain data only; no secrets; URLs from config.

## Decisions on open questions from intent.md
- Q1 disk (D9, carried): local disk on Thien's machine now, with the cap (R7). Which volume and how many bytes: Thien.
- Q2 archive load (D10, carried): runtime-adjusted streams, cap 8 by default, start 4.
- Q3 live tip (D8, carried): fullnode.mainnet.sui.io:443, configurable.
- Q4 storage, packing, coverage, language (Architect): C1-A Rust on the Mysten framework, C2-A one Mysten blob per checkpoint, C4-A two processes, C5-A chunked newest-first backfill, coverage from watermarks plus file audit.
- Floor (carried): 2024-10-14, resolved at 00:00 UTC+7 = cp 68,568,203 (F3). Thien may prefer 00:00 UTC = 68,671,061.
- D1 to D6: **parked** (they belong to the token-pages intent; not decided here).

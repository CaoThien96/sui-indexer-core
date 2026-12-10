# sui-indexer-core: Unit 1 walking skeleton

Project: sui-token-analytics | Run: sui-indexer-core-20261209 | Branch: eng/sui-indexer-core | Base: 3d7b937da265 | Code head: 5c1e0520ef87 (the PR adds only pr.md and run.log on top)

## Why
Unit 1 of docs/plan.md is the greenfield walking skeleton: "one checkpoint in from the live stream, one file stored, one coverage answer out" (plan.md, Unit 1). It gives later units (offline read, backfill, stream control, disk cap) one working path to build on. docs/spec.md was approved at H2 (PR #3 merged 6de3bed; run log 2026-12-10T09:56:53+0700).

## What changed
Rust crate `suix` in `indexer/` (22 files, +10,966 / -11 vs base). Per plan.md Unit 1:
- `indexer/src/main.rs`: clap CLI with every subcommand; unbuilt ones exit 2 "not in this unit".
- `indexer/src/config.rs`, `config/suix.example.toml`: config (store_dir, archive_url, fullnode_url, floor_time, stream and byte caps, control_path). No secrets.
- `indexer/src/store.rs`: FsStore: atomic blob put (tmp, fsync, rename, dir fsync), atomic watermark JSON, stale-temp sweep.
- `indexer/src/blob.rs`: newtype over the stock CheckpointBlobPipeline, commit writes via FsStore.
- `indexer/src/live.rs`: live indexer (fullnode stream, archive ingestion), L0 in `_suix/state.json`, live_bytes counter, live_min_free stop.
- `indexer/src/coverage.rs`: coverage fast mode, JSON and text, read-only.
- `indexer/src/lib.rs` (added by builder for tests), `indexer/tests/{store,coverage,live_bytes}.rs`.
- `.cursor/skills/verify-sui-indexer-core/`: the verify skill (plan.md: "/eng-create-verify-skill updates verify-sui-indexer-core"), `.gitignore` adds `.engineering/evidence/`.
- `docs/decisions.tsv`: 2 rows (N1, N2, below).
- `.engineering/work/sui-indexer-core/`: pr.md and run.log (copied as-is up to the PR brief line 2026-12-10T11:57:51+0700). The verify reports are not in this PR: scope.sh release-ops flags them as outside the release-ops role. They are at /workspace/projects/sui-indexer-core/.engineering/work/sui-indexer-core/verify-report.md and verify-report-2.md.

## Verification
Verified SHA: 38ac7e5cef30bdc03c57411e764cd991c52ef953 (verify-report-2.md). The code head of this PR is 5c1e0520ef87, which is 38ac7e5 plus one docs-only commit (`git diff --stat 38ac7e5 HEAD`: docs/decisions.tsv, 2 insertions). Verifier verdict: **ISSUES (N1, N2 nits only)**; Eng Lead accepted the nits without fix round 2 (run.log 2026-12-10T11:57:51+0700). There is no "VERIFY PASS" line in run.log; the two VERIFY lines are ISSUES.

Evidence dir: /workspace/evidence-verify/sui-indexer-core-38ac7e5/ (mirrored in the verify worktree at .engineering/evidence/sui-indexer-core/verify-38ac7e5/). Evidence lines quoted from verify-report-2.md:
- check.sh default: "check.sh default → PASS (gates SKIP, detached); cargo test 0 failed (7 coverage, 2 live_bytes, 7 store) — 01-check-default.txt"
- check.sh --ci: "check.sh --ci ENG_BASE=3d7b937da265 → PASS incl. release build — 03-check-ci.txt"
- Done check: "Done check plan.md:34 → PASS: exit 124, one range [354311327, 354311568], missing [], hi−L0 = 241 ≥ 200 — live-donecheck.log, coverage-donecheck.json; skill run gives 296 — skill-run/coverage-checks.txt"
- Crash: "Crash plan.md:31 → PASS: 4× kill -9 + restart resume at watermark+1, one range, 0 missing, 0 temps — 10-crash-f2-transcript.txt; kill at .tmp- leaves only the temp (no partial blob), and restart logs swept=1 — 20-tmpkill-transcript.txt, live-after-tmpkill.log; 311/311 blobs valid zstd, 0 missing in [L0, watermark] — 40-zstd-integrity.txt"
- F1 (verify skill): "F1 → PASS: 0 TODO-VERIFY hits; script exit 0, 12/12 checks pass incl. doctor and store_bytes==blob bytes — skill-run/."
- F2 (live_bytes): "F2 → PASS: store_bytes == sum of *.binpb.zst sizes after done check and after each of 4 kill -9/restart/stop rounds — 10-crash-f2-transcript.txt; new live_bytes tests pass."
- F3 (coverage read-only): "F3 → PASS: coverage json/text on missing store_dir (or file) → exit 1 ... 40 coverage runs during live: temp kept, no sweep, 0 ERROR — 30-f3-transcript.txt"
- F5: "F5 → PASS: store-traits dep removed from indexer/Cargo.toml ... check.sh --ci PASS — 03-check-ci.txt"
- Scope (builder role): "scope builder PASS 21 files — 00-scope-builder.txt"
- Gate: "guard.py gate . eng/sui-indexer-core → OPEN approved — 02-gate.txt"

Check: `.engineering/check.sh --ci` (lint, typecheck, test, build, secrets) runs on this PR as the eng-checks status check. Result: see PR checks (not claimed here before it runs).

## Risks
- Greenfield code in a new directory; no existing code is modified (the only non-added files are .gitignore and docs/decisions.tsv).
- Large lockfile (indexer/Cargo.lock, 9,037 lines) pins Mysten crates by one git rev; reviewers should not read it line by line.
- `suix live` talks to the public mainnet archive and fullnode; the report observed HTTP 429 on archive gap-fill after an outage (verify-report.md "Observation": "R1 (lag ≤ 60 s) after restart not met until Unit 4 throttle"). Throttling is Unit 4, not this PR.
- Per-put dir fsync (F4/N2) is safer but its cost at backfill is unmeasured.

## Merge danger
- Two-way door, from the diff: it adds code, tests, a config example and docs only. This PR contains no data migration, no public API or schema change, no deleted data and no published artifact. Nothing runs on merge; `suix live` writes to store_dir only when someone starts it.
- Caveat: the spec marks risk classes new-architecture, migration, security (risk_tier high), and the on-disk blob format (`<n>.binpb.zst`, `_metadata/watermarks`) becomes a de facto contract once stores exist. That format risk starts when data is written with it, not at merge.
- Blast radius: the new `indexer/` crate and a CI run; no other component consumes it yet. project.yaml says phase greenfield and "the human sets active once the walking skeleton PR is merged".
- Undo: revert this PR on GitHub (see Rollback).

## Rollback
Revert the merge commit of this PR on GitHub (a revert PR to main). Stores written by a test run live in store_dir (default `~/suix-store`, outside the repo) and are not touched by a revert; delete them by hand if wanted.

## Open nits (2)
- **N1** (verify-report-2.md): "between kill -9 and the next live start, coverage store_bytes is the last persisted value, about 10% low (18,763,246 vs 20,956,815); it is exact after restart. features/coverage.md documents this. Unit 5's cap should not rely on it while live is down".
  docs/decisions.tsv row: `2026-12-10T11:58+0700	unit1-closeout	N1 for Unit 5: the disk cap must recount store bytes from disk at start and not trust the persisted coverage store_bytes	after kill -9 and before the next live start, persisted store_bytes is stale, about 10% low (18,763,246 vs 20,956,815); exact after restart	verify-report-2.md:32; 10-crash-f2-transcript.txt	open, Unit 5`
- **N2** (verify-report-2.md): "spec.md:78 contradicts plan.md:12 and the code on dir fsync; the intent is not recorded."
  docs/decisions.tsv row: `2026-12-10T11:58+0700	unit1-closeout	N2: keep dir fsync after every blob put (indexer/src/store.rs rename_and_sync) instead of spec.md:78's 1 s batched dir fsync; spec.md:78 to be aligned at the next spec change (editing spec.md now would void H2)	safer on crash: a renamed blob is durable before its watermark can advance; cost unmeasured at backfill ~20 cp/s; revisit in Unit 3/6 if it limits throughput	verify-report-2.md:22,33; indexer/src/store.rs:292; plan.md:12	decided (spec text pending)`

## What is NOT verified
From verify-report-2.md "Not verified": "600 s run and steady lag ≤ 60 s (Unit 6); gap-fill under archive 429 (Unit 4, not retested); kill under disk-full or slow write; power-loss ordering; decode and digest (Unit 2); gate/scope on a real branch checkout (detached HEAD, gate run by hand); the skill's apt setup line (toolchain was already present)."
Also: the separate skill verify-sui-token-analytics still has TODO-VERIFY (out of scope, verify-report-2.md). The one commit after the verified SHA (5c1e052, decisions.tsv only) was not re-run through check.sh by the verifier (diff is docs only).

# Simplify: monitoring-dashboard unit snapshot (diff 244137d..b57c44f)
Architect, 2026-12-31T11:29 UTC+7. All path:line at b57c44f. Callers checked with `git grep -n <name> b57c44f -- indexer/`. check.sh PASS at b57c44f (/workspace/md-snapshot-logs/check.log).

## Rulings
1. Watermark cache keyed on file name + bytes (snapshot.rs:439-475), chunks.tsv kept on mtime+size (snapshot.rs:327-331, 428-432): **accept**.
   - Why: the stale read is real. /workspace/md-snapshot-logs/first-build.log:50-51 shows test (b) at 15000 instead of 20000 after a same-size rewrite.
   - Budget: watermark files are 192 bytes each (scratch stores under /workspace/scratch-sui-indexer-core/*/_metadata/watermarks). There is one per started chunk plus live; about 50 at the 47 GB backfill cap (about 1 GB per 10,000-checkpoint chunk; estimate, unverified). Reading them is about 50 open+read calls of 192 B per tick, about 10 KB, against the spec's tick p99 of 100 ms (spec R9). The mtime key already needed one stat per file, so the extra cost is one read per file.
   - chunks.tsv cannot go stale the same way. Its only writer is chunks::append_finished (backfill.rs:245 -> chunks.rs:137-153), which opens with O_APPEND and writes at least one full row. Every finish therefore grows the size, and the (mtime, size) key changes; the file is never rewritten or truncated by suix. Only a hand edit to exactly the same length could fool it, and the dashboard does not need to handle that.
   - plan.md unit 2 is amended; decisions.tsv has a row.
2. `Sample.archive.count_429_window` stays None in the sampler (snapshot.rs:291, :739) and the server fills it from `History::count_429` (history.rs:329-335): **accept**.
   - Spec "429 window" defines the count as the sum of the stored per-sample deltas over 24 h. Those deltas live in History, which the Sampler does not own (plan unit 2 builds Sample and History as separate pieces; unit 4 runs the loop "SSE broadcast from the 1 s sampler, history append").
   - Obligation for unit server (written into plan.md unit 4 as test (h)): each tick does sample -> history.append(&sample) -> `sample.archive.count_429_window = Some(history.count_429(sample.sampled_at_ms))` -> broadcast/store as /api/status. A None must never reach the page after the first tick.
3. History lines carry each role's last 429 counter (history.rs:106-123, written at :290-308, restored in open() :190-252): **accept, needed**.
   - Spec "429 window" says 429s of a still-running process that happened while the dashboard was down land in the first sample after it comes back, and a new (pid, started_at_ms) counts its full value. After a dashboard restart, the only way to tell "same instance, delta = value - previous" from "new instance, full value" is the last (instance, total) seen before the restart.
   - Without the mark, the first sample after every restart would count each running process's whole fetch_429_total again (double count).
   - Size: one CounterMark is about 55 B of JSON per role (`"live_429":{"pid":..,"started_at_ms":..,"total":..}`), so at most about 110 B per line next to a record of about 150 B. At 86,400 lines a day that is about 9.5 MB extra, about 22 MB for the 24 h on disk (spec D4 estimated ~26 MB/day). It is written only when the role has archive data (skip_serializing_if, history.rs:112-115). No change.

## Simplify items (removals, no behaviour change)
1. snapshot.rs:439-440: a stale duplicate comment. It says the key is "name, mtime and size", and the next comment (:441-443) contradicts it. Delete :439-440. Also fix the module doc at snapshot.rs:4-5 ("chunks.tsv and the chunk watermarks are cached by mtime and size") to "chunks.tsv is cached by mtime and size; watermark files are read every tick". Check: text only.
2. snapshot.rs:337 and :444-475: the watermark cache saves nothing.
   - The key reads every file's bytes every tick (:444-452), so a hit only skips parsing about 50 JSON files of 192 B.
   - Remove `ChunkCache.wm_stamp` and the `if self.chunks.wm_stamp.as_ref() != Some(&wm)` branch, and rebuild `self.chunks.watermarks` from `wm` every tick. The output is identical by construction.
   - Check: `git grep -n wm_stamp b57c44f -- indexer/` shows only :337, :454, :474. tests/dash_snapshot.rs (b) still gives 15000 then 20000.
3. snapshot.rs:599, :606-609 and :760-769: `chunks::plan` is rebuilt twice per tick. That is about 29k chunks for a full-history floor (estimate, unverified), each followed by a linear `find` per watermark. The lookup always equals the fallback formula already next to it, `(lo + (t_hi - lo) % CHUNK_SIZE).min(t_hi)` (same as cap.rs:97):
   - for a plan chunk lo = l0 - 10000(k+1), the formula gives lo + 9999 = its hi;
   - for the floor chunk, (l0 - 1 - floor) % 10000 = hi - floor (chunks.rs:46-58).
   Changes:
   - Delete the plan lookups and keep only the formula. Make it one private `fn chunk_hi(lo, t_hi) -> u64` used by both places; this removes the duplicate closure.
   - Set `plan_chunks = Some((l0 - floor).div_ceil(CHUNK_SIZE) as usize)`, which equals `chunks::plan(l0, floor).len()` (one chunk per started 10,000 below l0, the last clipped at floor).
   - Drop the `plan` and `floor` parameters from `current_chunk` (floor is only used to build the plan, :760).
   Check: tests (b) and the current-chunk cases in tests/dash_snapshot.rs unchanged and passing; `git grep -n "chunks::plan" b57c44f -- indexer/src/dash` returns nothing afterwards.
4. history.rs:184, :197, :245-247, :262, :310, :330-334, :351-352: `History.deltas` duplicates `records[i].delta_429`. Both are pushed at the same three places and pruned by the same rule (:349-352), and records already carry (sampled_at_ms, delta_429). Remove the field and have `count_429` sum `self.records` with the same window filter. Check: tests/dash_snapshot.rs:497, :508, :512 unchanged.
5. history.rs:48, :61-64, :78-90: `Delta429.deltas`, `push_stored` and `window_sum` are dead in production.
   - `push_stored` has no caller.
   - `window_sum` is called only from tests/dash_snapshot.rs:460-474.
   - `Delta429.deltas` is never pruned, so inside a long-running History it grows by 86,400 entries per role per day without bound. Removing it also fixes that, with no visible change.
   - Keep `observe` (returning the delta), `last` and `restore_last`.
   - In tests/dash_snapshot.rs, move the window assertions at :460, :468, :470-474 to History. Same values through `History::append_record` with delta_429 = 0, 2, 3, 1 at the same times, then `count_429`. This keeps the exactly-24-h boundary case. These are the unit's own new tests, and the asserted values are unchanged.
   Check: `git grep -n "window_sum\|push_stored" -- indexer/` returns nothing.

Looked at and kept:
- snapshot.rs:190-200 `pid_alive` duplicates the private store.rs:292-302. Sharing it would touch store.rs, which is outside this diff; leave it.
- snapshot.rs:797-799 `lock` duplicates the private status.rs helper (the same reason).
- ProcessesPanel::get (snapshot.rs:238-245) is used by history.rs:281. ArchivePanel::label / ProcessState::label are used by the page and tests. chunk_pct is pub for tests/dash_snapshot.rs:321-323.

## Spec/plan compliance before VERIFY
A. store_bytes tracked mode re-stats the open chunk every tick. snapshot.rs:569 calls `cap::tracked` each tick, which stats every checkpoint number of each started, unfinished chunk (cap.rs:90-100): up to 10,000 `stat` calls per open chunk per tick. Spec Design says to cache "sizes of files below a chunk's committed watermark". Not implemented. Ruling: the spec's hard bound is R9 (tick p99 <= 100 ms), so prove it rather than add a cache now.
   - plan unit 4 test (g) must use a fixture with one started chunk of 10,000 files and a fresh live status (tracked mode).
   - If p99 > 100 ms there, add the cache in snapshot.rs in that unit.
   Written into plan.md unit 4 (g).
B. Download rate on a new instance. Rates (snapshot.rs:363-399) skips the first observation of an instance instead of counting its full value as spec "429 window" last bullet says ("same delta rule on bytes_total and fetch_ok_total"). Accept the code. Counting the full value would put every byte since process start into one 10 s window, a fake spike of up to GBs/s after every dashboard or indexer restart. The spec text goes to the deferred alignment batch with the D6 sui-http wording. No H2: no risk class changes.
C. Minute prune. `History::prune` exists (history.rs:338-353), but only `open` calls it. The spec's "every minute: same prune" is the server loop's job; plan unit 4 Code already says "minute prune". Test (f) there must show a record crossing 24 h disappears without a restart (injected clock).
D. `rates` divides by the full 10 s even during the first seconds after start (snapshot.rs:395), so download_bps reads low for up to 10 s. That is cosmetic and inside the spec's "averaged over the last 10 s". No change.
E. Unit 2's check holds: check.sh PASS, scope PASS for 6 files (/workspace/md-snapshot-logs/check.log, scope.log).

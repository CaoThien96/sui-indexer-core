# Simplify: monitoring-dashboard unit done-dash (diff d29b71f..2795e90)
Architect, 2026-12-31T14:57 UTC+7. Line numbers refer to 2795e90. Files: scripts/done/07-dash.sh (719 lines), scripts/done/README.md, .cursor/skills/verify-sui-indexer-core/features/dashboard.md. Evidence:
- /workspace/md-done-dash-logs/smoke.log: SCRATCH=1 SMOKE=1, mainnet live, 10 checks passed, SMOKE exit 3.
- busy-port.log: FAIL, exit=1.
No cargo command and no script was run by me. The server unit's simplify content is in git at a9b94d0.

Verdict for the unit: **ISSUES**. The SCRATCH=0 path (Thien's real store) has two blocking safety gaps, F1 and F2 below. The SCRATCH=1 path and the R1-R10 coverage are sound.

## 1. Ruling: how 07-dash.sh runs (SCRATCH=0 starts its own live, backfill and dash on the SUIX_CONFIG store)
**Accept the design, with two blocking fixes (F1, F2) and a plan wording amendment.**
- Why starting its own processes is needed: several checks need the processes' own logs or a signal.
  - R4 and R5 read "paused=true" and "streams=N reason=control" from the live and backfill logs (07-dash.sh:476-477, 511-512, 525-526).
  - R6 sends SIGTERM to live and restarts it (07-dash.sh:601, 608).
  - R8 needs live and backfill pids to prove they survive (07-dash.sh:631-632).
  - An already-running indexer's logs and pids belong to Thien's terminal, so attaching to it could not check any of these.
- "01-06 follow the same pattern" is only half true:
  - 01, 02, 03 and 06 start their own live/backfill on a fresh scratch store under $WORK (01-live10.sh:19-21, 02-kill9.sh:46-48, 03-netcut.sh:57-59, 06-cap.sh:61-63).
  - 04 and 05 use a dedicated SUIX_STORE that defaults to $SUIX_WORK/chunk-store (04-chunk-compare.sh:18, 05-offline-read.sh:17).
  - All of them write their own control.toml through make_config/write_control (lib.sh:195-219). None of them touches Thien's real store or his control.toml.
  - 07 with SCRATCH=0 is the first runner that does both (07-dash.sh:663-677), so it needs the guards below.
- What is already safe:
  - Busy port: it FAILs before anything starts (07-dash.sh:646-651; busy-port.log ends "exit=1").
  - It never kills a user process. It only refuses (die, 07-dash.sh:669-676). Processes are stopped by pid only, never by name (lib.sh:221-262).
  - The EXIT/INT/TERM trap stops every pid the script started with SIGTERM, then SIGKILL after 90 s, so watermarks get committed (lib.sh:68-70, 114-125, 249-262). History goes to $WORK/history, never ~/.suix-dash (07-dash.sh:654).
  - The pause lasts about 90 s and is then resumed (07-dash.sh:473-495). Pause only stops archive fetches; live keeps following the tip (spec R4 copy).
- **F1 (blocking for SCRATCH=0): the "already running" guard only looks at status files** (07-dash.sh:669-676).
  - A suix live or backfill built from main has no status writer, because the status file arrives with this branch's unit 1. That is exactly the indexer Thien runs today.
  - The indexer has no store lock (`git grep -n "flock\|LOCK_EX" 2795e90 -- indexer/src` finds nothing).
  - So the first real run would start a second live on his store next to his own.
  - Builder fix in 07-dash.sh, after :668 and before :680, for SCRATCH=0 only. Refuse (die, exit 2, nothing started) when either check finds something, and print what it found:
    - (a) `pgrep -fl 'suix( .*)? (live|backfill)( |$)'` lists any process other than this script's;
    - (b) the mtime of `$STORE/_metadata/watermarks/checkpoint_blob.json` or of any `checkpoint_blob@bf-*.json` changes during a 10 s watch.
  - Detecting by name is fine; the script must still never kill by name.
- **F2 (blocking for SCRATCH=0): Thien's control.toml is changed and not put back.**
  - R4 ends with paused = false (07-dash.sh:490). R5 ends with max_streams = cap (07-dash.sh:534).
  - If the run is interrupted during R4 or R5, the file keeps paused = true or max_streams = cap+5. His next `suix backfill` would then start paused.
  - Builder fix in 07-dash.sh:
    - Right after CTRL is set (:668), save its bytes to $WORK/control.orig, or note that it was missing.
    - Add `restore_control`. It writes the saved bytes back with `cat > "$CTRL"` so a symlink and the permissions are kept, or removes the file if it was missing at the start. It skips the restore and logs a note when the current bytes differ from the last bytes this script wrote (Thien edited it during the run).
    - Call it at the end of main (after :716) and on exit: in main, `trap 'rc=$?; restore_control; (exit $rc); _on_exit' EXIT`, so lib.sh's result line keeps the real exit code.
    - Log "control.toml restored" in subchecks.txt.
  - The same restore is harmless for SCRATCH=1.
- Plan wording: plan.md unit 5 says "against the running indexer (or a scratch store when SCRATCH=1)". **Amended** to "on the store of SUIX_CONFIG with live, backfill and dash started and stopped by the script (Thien stops his own first; the script refuses while any suix live/backfill runs or the watermarks move, and restores control.toml on exit), or on a scratch store when SCRATCH=1". Spec.md:169 ("with suix live and suix backfill running") still holds, so no spec change.

## 2. R2 wording to put to Thien at the PR (spec.md:171; I did not edit spec.md)
Before (spec.md:171):
> R2: bracketing, 10 rounds: A = GET /api/status, C = `suix coverage --json`, B = GET /api/status with B.sampled_at_ms > C end time. Pass when for live_hi, stored_checkpoints, store_bytes, fullnode_height: A <= C <= B; ranges and missing equal A's or B's after setting the live range top to C.live_hi; lag_cp: A <= C <= B within the tip's own movement; |lag_s(C) - lag_s(A or B nearest in time)| <= 2. Unit test: on a fixture store with no writers, the sample equals coverage::fast_report field for field and store_bytes equals cap::recount.

After:
> R2: source-time bracketing, 10 rounds: A = GET /api/status; C = `suix coverage --json` with its start and end times C_start, C_end; B = the first GET /api/status with sampled_at_ms >= C_end + 2000 and live.tip_at_ms > C_end, taken within 10 s of C_end (no such B: the round fails). The 2 s cover the 1 s status-file period and the 1 s sampler tick; tip_at_ms is when the dashboard's tip request started, so the tip in B was asked for after coverage asked for its own. Pass when, in every round: for live_hi, stored_checkpoints, store_bytes and the tip (coverage fullnode_height): A <= C <= B; C has as many ranges as A or B, and when A, B and C have the same number of ranges every range boundary of C lies between the same boundary of A and B (upper ends A <= C <= B, a lower end moving down B <= C <= A), with at most 2 of the 10 rounds allowed a range-count change (and so no boundary check); in each of A, B and C, missing is exactly the gaps between its own ranges from floor (or the lowest stored checkpoint when floor is unset) up to its top range's upper end, and C.floor equals A's or B's floor; lag_cp = tip - live_hi in A and in B; |lag_s(C) - lag_s(A or B, whichever is nearer in time)| <= 2. Each round logs C_start, C_end, B.sampled_at_ms and B.tip_at_ms. Unit test: on a fixture store with no writers, the sample equals coverage::fast_report field for field and store_bytes equals cap::recount.

Corrected 2026-12-31T15:18 UTC+7 (ruling R2-missing below): the first draft said "and the same for missing", which is wrong, because a gap's ends move opposite to a range's ends.

Why it changed: in the server VERIFY at c511fd9, R2 passed only 2/10 for tip, 6-8/10 for store_bytes and 7/10 for ranges and missing with the old rule. The tip is polled once per tick and is 1-2 s old, store_bytes comes from a status file written every 1 s, and the gap-fill boundary moves between A and B (decisions.tsv rows of 2026-12-31 13:46). With the new rule the box smoke passed 10/10 (smoke.log:31-43).

## 3. Simplify items
none. I checked every function in 07-dash.sh: each one defined is called at least once (grep -cw per name). Every global in :61-82 is read. No function is a one-caller wrapper that only renames a lib.sh helper: `cmp_ok` (:101-115) compares without recording, which lib.sh's `check` cannot do. No comment restates the line under it. README.md and features/dashboard.md are prose with no duplicate sections.

## 4. R1-R10 vs the script and the smoke evidence
| R | Script | Verdict |
|---|---|---|
| R1 | 07:298-353: 0.2 s watermark loop + curl -N; 20 changes, event live_hi >= change within 2 s; screen capture by hand (:351, features step 1) | matches; smoke worst 828 ms (smoke.log:29) |
| R2 | 07:355-452 | follows plan unit 5. B >= C_end + 2000 and tip_at > C_end (:399); no B within 10 s -> round FAIL (:396-406); A <= C <= B for 4 values (:408-411); per-boundary range bracket (:412-420); lag_cp identity (:423-425); lag_s nearest (:426-429); 10 rounds, fewer = SMOKE (:643); per-round log (:440-442, r2-rounds.tsv). Gaps F3 and F4 |
| R3 | 07:454-465: df -Pk Avail x 1024 within 1 %, 5 rounds | matches |
| R4 | 07:467-498 | matches the spec (diff = paused line, both logs, both control_applied, N flat 60 s after a 30 s settle, resume within 120 s). The page copy is checked by hand (features step 3) |
| R5 | 07:500-537 | matches (1 and cap, logs, status files, cap+1 and 0 -> 400 with the file unchanged, hand edit cap+5 -> reason=cap, page shows file and applied) |
| R6 | 07:580-614 | matches (store at 0.99 x current %, free + 1 GB, defaults clear, SIGTERM live -> lag fires within 70 s, clears after restart once lag_s <= 60) |
| R7 | 07:558-578 | matches (>= DASH_OPEN_SECS of 60 s buckets after reload and restart, no bucket older than 24 h, the 25 h seeded segment deleted). $WORK/history is fresh per run, so old buckets cannot satisfy it |
| R8 | 07:616-634 | matches, and also checks that live and backfill are still alive |
| R9 | 07:539-556 | matches the spec text (coverage lag_s <= 60, every tick p99 <= 100, ps %cpu average <= 5, no fsync in status.rs). Note: Linux `ps %cpu` is a lifetime average and macOS's is a decaying recent one; the spec names `ps -o %cpu`, so not a gap |
| R10 | 07:242-296 | matches the amendment. The suix pid is the only listener on 127.0.0.1:<port> (:247, exact match); LAN IP probe; 0.0.0.0 -> exit 2; Host 421; no token, foreign Origin and text/plain -> 403 with control.toml unchanged; no Access-Control-*; other-host output via R10_REMOTE_OUT, required outside SMOKE (:280-294) |
| DASH_LISTEN / busy port | 07:61-62, 139-145, 646-651 | matches: the default is 127.0.0.1:8790, a listener or an answered connect FAILs, the message names the port and DASH_LISTEN, nothing starts, and no other port is picked (busy-port.log) |

Gaps:
- **F1, F2**: blocking, see section 1.
- **F3 (non-blocking, fix with F1/F2): R2 never compares `missing`.** dash() and cov() (07:366-373) leave it out, but spec R2 names missing ranges. Unit test 2(a) pins missing = fast_report on a quiet fixture, which is why this does not block. Fix: add `"missing": x["coverage"]["missing"]` in dash() and `"missing": x["missing"]` in cov(), and run the same count and per-boundary loop as :412-422 on missing.
- **F4 (non-blocking): when the range count changes between A and B** (a gap closed or opened), the round passes with only a note (07:421-422). That is acceptable because count equality with A or B is still checked (:413-414). Fix: count such rounds in the last line (`count_changed=<n>`) and FAIL R2 if more than 2 of 10 rounds have no boundary check. That keeps R2 from passing on rounds where the bracket never ran.
- **F5 (unverified, not a code gap):** the SCRATCH=0 path has never run; the only evidence is SCRATCH=1 on the box. The first real run on Thien's Mac exercises it, after F1 and F2.

## 5. Follow-up rulings (2026-12-31T15:18 UTC+7, Builder draft /workspace/md-done-dash-f-logs/07-dash-F1-F4.uncommitted.patch)
**R2-missing: neither (a) nor (b). Check missing as a per-sample identity; let the ranges bracket carry the timing.**
- Evidence:
  - Coverage computes missing as `missing_ranges(stored, floor.unwrap_or(first.0), last.1)` (coverage.rs:122-125, function at :57). The dashboard calls the same function with the same arguments (snapshot.rs:533-536).
  - So in every sample, missing is exactly the complement of that sample's ranges inside [floor or the lowest stored checkpoint, top range's upper end].
  - Once the ranges are bracketed, bracketing missing on its own adds no timing information. It only adds false FAILs. Smoke round 10 (r2-rounds.tsv): C ranges [[361861442,361861733],[361871442,361871737]] and floor 68671061 give exactly C missing [[68671061,361861441],[361861734,361871441]]. Yet the draft FAILed "missing 1 lower A=361861734 C=361861734 B=361861736", because a gap's lower end rises as data arrives.
- Why not (a), the mirrored rule:
  - It is correct only while the counts are equal.
  - Missing can change count while the range count does not: when backfill reaches the floor, the gap [floor, first.lo-1] disappears with the same number of ranges. Such rounds would fall into count_changed and use up the F4 allowance for nothing.
- Why not (b), either direction: it would pass a boundary that moved backwards, so it is too weak.
- What the identity catches: a dashboard missing that disagrees with its own ranges or floor. That is the only way the dashboard's missing can be wrong, given the shared function.
- C.floor must equal A.floor or B.floor. The floor is set once by backfill (state.json), and coverage's JSON carries floor (coverage.rs:22).
- Gaps that disappear or split change the range count. That is already handled by the range-count rule plus F4 (count_changed counts range-count changes only, at most 2 of 10).
- Builder fix in 07-dash.sh (draft lines for dash()/cov() and the loop over ("ranges", "missing")):
  - Add `"floor": x["coverage"]["floor"]` to dash() and `"floor": x["floor"]` to cov().
  - Run the bracket loop for "ranges" only.
  - Add `gaps(ranges, floor)` in the python, the same algorithm as coverage::missing_ranges with lo = floor if floor is not None else ranges[0][0], hi = ranges[-1][1], and [] when there are no ranges.
  - For X in A, B, C: FAIL "missing X != gaps(ranges, floor)" when X["missing"] != gaps(X["ranges"], X["floor"]).
  - FAIL "floor A=.. C=.. B=.." when C["floor"] not in (A["floor"], B["floor"]).
  - count_changed counts range-count changes only. Keep the missing_A_C_B column for the record.
  - Update the header comment (draft lines 20-21) to "Missing: in A, B and C exactly the gaps of its own ranges above floor; C.floor = A's or B's."

**F2 trap: accept the draft `trap 'rc=$?; set +e; restore_control; (exit $rc); _on_exit' EXIT`.** My original wording without `set +e` was wrong.
- Evidence: a bash test on the box with the same shape (subshell with set -e, `_on_exit` opening with `local rc=$?` and ending `exit "$rc"` as lib.sh:86-111 does):
  - body ok -> "on_exit rc=0", exit 0;
  - `false` under set -e -> rc=1, exit 1;
  - `exit 2` (die) -> rc=2, exit 2;
  - restore_control returning non-zero still reaches _on_exit with the original rc;
  - the literal form without `set +e` printed "restore", then exited 1 without running _on_exit (the Builder's finding).
- Why it works:
  - `(exit $rc)` sets $? back to the original status.
  - `local rc=$?` in _on_exit (lib.sh:87) reads it before anything else runs, and _on_exit ends with `exit "$rc"`, which sets the script's status. INT and TERM go through `exit 130` (lib.sh:70) into the same EXIT trap.
  - restore_control runs before _on_exit, so a "not restored" note reaches the result line.
- The global `rc` it sets is only read inside the trap.
- Order: control.toml is restored before _cleanup stops live and backfill. That is harmless: they re-read control.toml every 5 s and are stopped right after.
- An F1 refusal dies before ctrl_save and before this trap is set, so nothing is restored and lib.sh's own trap reports the refusal.

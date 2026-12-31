# Intent: Fix the gaps found by Thien's Mac done-check of sui-indexer-core
Status: proposed
Author: Thien Cao · Date: 2026-12-31 · Source: Mac done-check verify report (.engineering/work/sui-indexer-core/verify-report-mac.md, sha256 2faa31d0…6763), relayed by Eng Lead · Written by: eng-ba

## Problem
The parent intent's "done means" is that all checks pass on Thien's machine (docs/intent.md:37; docs/spec.md:136-143, R1-R8). On Thien's Mac at 52b1496, 01-live10 and 04-chunk-compare PASS, but 02-kill9, 03-netcut, 05-offline-read and 06-cap FAIL (verify-report-mac.md, "Per-script verdicts").
- 02 and 05: `suix` reports 3 objects as "stored but not referenced". Each is an immutable ImmOrOwned transaction input, which objects.rs does not count as declared (verify-report-mac.md, "02 and 05"; reproduced on the box, "Reproduced on this Linux box").
- 06 (B2, D3, F2, H2): ANSI colour codes in the logs break the scripts' greps. The behaviour behind them is correct (verify-report-mac.md, "06 B2, D3, F2, H2").
- 03: a real archive 429 reset the streams, and lag was still 503 s when the 900 s recovery window closed. Gaps were 0, so spec R6 held (verify-report-mac.md, "03"; docs/spec.md:140).

## Proposed outcome
On Thien's Mac, at the merged fix commit, done-checks 01 to 06 all PASS, so the parent "Done means" holds there. This task adds no new scope.

## Affected users and systems
Thien, who operates the indexer on his Mac, and the later consumers that read stored checkpoints (docs/intent.md:13-14). Affected: the object reference check used by `suix read` and `suix coverage --audit --decode`, `suix` log output, and the 03-netcut check script.

## Scope
- M1: a checkpoint whose transaction takes an immutable ImmOrOwned input passes the object check, and that object is checked against the digest in its transaction input (plan "Fix mac-done", 19af0bcf83a1:docs/plan.md:308).
- M2: log output written to a file or pipe, or with NO_COLOR set, has no ANSI colour codes, so the done-check greps match. Colour on an interactive terminal stays allowed (plan:321).
- M3: the 03-netcut recovery window allows 1800 s instead of 900 s. The lag ≤ 60 s recovery target is unchanged (Decisions).
- M4: Thien reruns 02, 03, 05 and 06 on his Mac at the merged fix commit, and the Verifier reports the result (plan:392).

## Non-goals
- Throttle redesign. F-03 option C (live ramps faster, +1 stream per 100 clean fetches) and option D (live priority over backfill on one IP) (plan:347-348).
- Any change to stored bytes, layout, watermarks or CLI output (plan:319).
- Any new feature or scope beyond closing these gaps.
- The monitoring-dashboard work.

## Acceptance criteria
- [ ] On Thien's Mac at the merged fix commit, `bash scripts/done/02-kill9.sh`, `03-netcut.sh`, `05-offline-read.sh` and `06-cap.sh` each end with a line starting `PASS` and exit 0 (scripts/done/lib.sh:56).
- [ ] 01-live10 and 04-chunk-compare still PASS on the Mac, by rerun or by evidence carried from 52b1496 with the reason recorded (plan:392).
- [ ] Regression for M1: on the box repro store (/workspace/scratch-verify-mac/repro, cp 361509370-361509410), `suix read --lo 361509370 --hi 361509410` exits 0 with `objects_failed=0`, and `suix coverage --audit --decode` reports 0 decode failures. Before the fix both exit 1 with the 3 "stored but not referenced" lines for object 0xd2eacdb0…bdcd (verify-report-mac.md, "Reproduced on this Linux box").
- [ ] Regression for M1: a stored copy of that immutable input with one byte changed fails the check with `digest mismatch` (plan:317, :361).
- [ ] With NO_COLOR unset, `suix` stderr redirected to a file suix.log gives `grep -c $'\x1b\[' suix.log` = 0. The same holds with NO_COLOR set.
- [ ] With stderr on a terminal and NO_COLOR unset, colour is still allowed (for example `script -qc 'suix live ...' /dev/null | grep -c $'\x1b'` > 0; plan:378).
- [ ] 03-netcut uses RECOVER_MAX_SECS 1800 by default, and still requires lag ≤ 60 s and 0 gaps.

## Constraints
- Free only, no paid provider. Personal machine first; VPS or proxies only as a last resort with Thien's OK (docs/intent.md:40-41).
- The Mac rerun is run by Thien on his Mac.
- Existing tests are not edited to pass (AGENTS.md).

## Risks
- More objects are digest-checked. A wrong rule could still reject valid checkpoints, or accept a corrupted object.
- 03 may still time out if two or more real archive 429s hit in one run. The plan says that becomes a C/D decision for Thien, not another window bump (plan:392).
- Risk class (BA reading, for the Architect to mark): security covers "input handling at a trust boundary" (.engineering/templates/spec.md:26), and the parent spec marks security for untrusted endpoint data, mitigated by digest checks (docs/spec.md:124). M1 changes which objects are digest-checked, so security is touched. The Architect calls it "touched, already marked" and "no new H2" (plan:352). The conservative reading is that security is touched, so H2 applies to this task's spec. Migration is not touched (plan:353).

## Decisions
- F-03 option A: RECOVER_MAX_SECS 900 → 1800, lag ≤ 60 s target unchanged (Thien, 2026-12-31 21:45 ICT, "chọn A", relayed by Eng Lead; run log .engineering/work/sui-indexer-core-macfix/run.log).
- No new decision by the BA.

## Open questions
None for Thien.
1. Whether this task needs its own spec with H2, given the security class above. Eng Lead and Eng Architect.

## Done check for Eng Lead
Checks 01-06 all PASS on Thien's Mac at the merged fix commit. Evidence: the Mac verify report for that commit.

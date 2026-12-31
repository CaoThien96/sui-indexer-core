# Plan: Monitoring dashboard for sui-indexer-core (from spec.md 2026-12-30)
Spec: .engineering/work/monitoring-dashboard/spec.md (H2 needed: new-architecture, security). Build starts only after `python3 .engineering/hooks/guard.py approval . spec monitoring-dashboard` passes.
Unit ids are round.sh-valid (^[A-Za-z0-9][A-Za-z0-9._-]{0,23}$, .engineering/round.sh:42). Each unit: tests first, then code, then `ENG_ROLE=builder ENG_UNIT=<id> .engineering/check.sh`.

## Files that change
- indexer/Cargo.toml, indexer/Cargo.lock: direct deps sui-http = "0.3.1" (crates.io, the same copy the pinned sui workspace uses: sui Cargo.toml:772; one entry in the lock), tonic = { version = "0.14.6", default-features = false } and tower = { version = "0.5.3", default-features = false, features = ["util"] } (both already in the lock through sui-rpc; needed to attach the byte layer, ruling 2026-12-30 below), axum = "0.8.3", tokio-stream = "0.1.17", toml_edit = "0.19.10" (versions already in Cargo.lock; no new crate sources). Unit status adds sui-http, tonic, tower; Unit control adds toml_edit; Unit server adds axum, tokio-stream (tower-http only if needed, 0.6.8).
- indexer/src/status.rs (new): StatusV1 types, writer task, exit record, last-error tracing layer, archive byte-count layer (copy of the framework's ingestion/byte_count.rs pattern).
- indexer/src/throttle.rs: counters fetch_ok_total / fetch_429_total / fetch_err_total in Throttle::run; read accessors ceiling(), paused(), last_control(), counters(). No change to AIMD or log lines.
- indexer/src/live.rs, indexer/src/backfill.rs: attach the byte layer to the archive client in archive_client; spawn the status writer (outside the Service whose errors stop live); publish live_bytes / current chunk.
- indexer/src/main.rs: install the last-error layer; `Dash` subcommand (stub exits 2 in Unit status, real in Unit server); write the exit record on every return.
- indexer/src/lib.rs: `pub mod status; pub mod dash;`
- indexer/src/dash/mod.rs, snapshot.rs, alerts.rs, history.rs, control.rs, server.rs (new; stubs created in Unit status so later units own disjoint files).
- indexer/src/dash/assets/index.html, indexer/src/dash/assets/app.js (new, embedded with include_str!).
- indexer/tests/status.rs, dash_snapshot.rs, dash_history.rs, dash_control.rs, dash_server.rs (new). Existing test files: no change, except indexer/tests/throttle_wiring.rs:176, which only destructures the third return value of live::archive_client (item (h)); no assertion changes.
- scripts/done/07-dash.sh (new), scripts/done/README.md (section for 07), .cursor/skills/verify-sui-indexer-core/features/dashboard.md (new; the journey below).

## Order of work
1. status - indexer side: counters, status files, last error, byte counter; dash stubs.
   Tests first (indexer/tests/status.rs, plus new cases in a new test file only):
   (a) Throttle::run counts: 3 Ok, 2 is_429 errors, 1 other Fetch error, 1 NotFound -> ok=3, 429=2, err=1; AIMD results identical to today's (same limit sequence as tests/throttle.rs expects).
   (b) writer on a temp store: after 2.5 s, `_suix/status-live.json` parses as StatusV1 v=1, updated_at advances; no file containing `.tmp-` is ever created (scan during 200 writes); a reader looping 1,000 times never sees a partial file.
   (c) finish(reason) writes state=exited with the reason; a second call is a no-op.
   (d) last-error layer: a WARN then an ERROR event -> last_error is the ERROR, message cut to 500 chars.
   (e) unwritable `_suix/` (chmod 0500 on a temp dir): writer logs and keeps going; a run_with live on the fixture store is not stopped by it.
   (f) byte layer: a body of N bytes through the layer adds N to bytes_total (unit test on the layer with an in-memory http body).
   Code: status.rs; throttle.rs counters/accessors; live.rs/backfill.rs wiring; main.rs layer + exit record + `Dash` stub (exit 2, the main.rs:1 pattern); lib.rs; empty dash/*.rs stubs; Cargo.toml sui-http.
   Check: `cd indexer && cargo test --test status --test throttle --test throttle_wiring --test live_bytes --test cap` then `ENG_ROLE=builder ENG_UNIT=status .engineering/check.sh` PASS; `git diff origin/main --stat -- indexer/tests/` lists only the new indexer/tests/status.rs and the one-line indexer/tests/throttle_wiring.rs change from item (h).
   Ruling 2026-12-30 22:15 UTC+7 (Architect, after 383e640): D6-A stands; attach the byte layer. D6-B's winning condition ("the layer cannot attach") is not met: it attaches with two direct deps whose exact versions are already in indexer/Cargo.lock (tonic 0.14.6 :5964, tower 0.5.3 :6028, both deps of sui-rpc), so no new crate source and no spec change. The intent's Scope asks for a download rate (intent.md:19); checkpoints/s alone is not one. Follow-up for the Builder, same unit, one commit:
   (g) Cargo.toml: add tonic and tower exactly as in /workspace/md-status-logs/byte-attach-proof.diff; the Cargo.lock diff may only add "tonic" and "tower 0.5.3" to the suix package's dependency list (no new [[package]] entry).
   (h) live.rs archive_client: create `bytes = Arc<AtomicU64>`, attach `CallbackLayer::new(status::ByteCount::new(bytes.clone()))` plus the `map_request` rebox as in the proof diff, and return it: `archive_client(..) -> anyhow::Result<(IngestionClient, Arc<Throttle>, Arc<AtomicU64>)>`. Callers: live::run and backfill::run pass it on with `status.set_archive(throttle, bytes)`; verify.rs ignores it; indexer/tests/throttle_wiring.rs:176 becomes `let (_client, throttle, _bytes) = live::archive_client(&cfg, metrics()).unwrap();` and nothing else in that file changes. throttled_client is unchanged (tests build it without a layer).
   (i) status.rs: ArchiveStatus.bytes_total becomes `u64` (not Option), read from the Arc in snapshot(); `archive` stays nullable (null until the archive client exists, e.g. live failing at first start: /workspace/md-status-logs/smoke.txt). Delete the "not attached yet" text in the module docs (status.rs:9-13) and on bytes_total (status.rs:139).
   (j) Test: extend indexer/tests/status.rs (new file of this unit, so editing it is allowed): a Status with set_archive(throttle, bytes) where bytes = 1234 reports archive.bytes_total = 1234 in snapshot() and in the written file.
   Check: `cd indexer && cargo test --test status --test throttle --test throttle_wiring --test live_bytes --test cap`; `ENG_ROLE=builder ENG_UNIT=status .engineering/check.sh` PASS; `git diff 1c737391a0bd -- indexer/Cargo.lock` adds only the three lines "sui-http", "tonic", "tower 0.5.3" in the suix package; runtime smoke as /workspace/md-status-logs/smoke.sh against the real archive: in status-backfill.json, bytes_total > 0 whenever fetch_ok_total > 0, and bytes_total grows between two reads 5 s apart while fetching. If the attach does not compile with these deps, stop and report to Eng Lead (no other crates, no feature changes beyond the proof diff).
   Also apply simplify-status.md (/workspace/projects/sui-indexer-core/.engineering/work/monitoring-dashboard/simplify-status.md) items in the same commit.
2. snapshot - dashboard data model, no HTTP (depends on 1).
   Tests first (indexer/tests/dash_snapshot.rs, dash_history.rs) with an injected clock and FreeSpace:
   (a) on a fixture store with no writer: Sample's l0, floor, ranges, missing, stored_checkpoints, live_hi, lag_s (same clock) equal coverage::fast_report; store_bytes equals cap::recount (source=recount when no live status, tracked when a fresh live status gives live_bytes).
   (b) backfill progress: floor None -> "not started"; T=[975000, 999999] with chunk watermarks [990000, 999999] full and [980000, 984999] partial -> N = 15000, D = 25000; a watermark above hi is clipped; live range never counts; chunk_pct of the partial chunk = 0.5.
   (c) process state: missing file / exited / running fresh / running stale with live pid / running with dead pid -> the five states of the spec.
   (d) alerts at boundaries: lag 60.0 not firing, 60.1 firing, lag None firing; store exactly 90 % firing; free exactly 10 GB not firing, 1 byte less firing.
   (e) 429 deltas: counter 0,2,5 same instance -> 5; new pid with 1 -> +1; sum over window excludes samples older than 24 h.
   (f) history: write 700 samples, drop and reload from the dir -> same 60 s buckets; a torn last line is skipped; a segment whose hour ended 25 h ago is deleted on load and never returned.
   Code: dash/snapshot.rs (sampler step, tracked/recount choice with 60 s recount cache, mtime caches for chunks.tsv and watermarks, tip task single-flight with 2 s timeout and 5 s back-off), dash/alerts.rs, dash/history.rs.
   Check: `cd indexer && cargo test --test dash_snapshot --test dash_history` then `ENG_ROLE=builder ENG_UNIT=snapshot .engineering/check.sh` PASS.
   Amended 2026-12-31T11:29+0700 (Architect, SIMPLIFY after b57c44f): the chunk watermark files are keyed on name + bytes, not mtime and size. On ext4 a same-size rewrite within the timestamp granularity kept the old values (test (b): 15000 instead of 20000, /workspace/md-snapshot-logs/first-build.log:50). They are 192 B each, about 50 at the cap, so reading them every tick is within R9. chunks.tsv stays on mtime + size: it is append-only (chunks.rs:137-153), so every row grows the size. Sample.archive.count_429_window is None from the sampler; unit server fills it (unit 4 test (h)). History lines keep each role's last 429 counter so deltas continue across a dashboard restart (spec "429 window"). Follow-up: apply simplify-snapshot.md items 1-5 in one commit (unit snapshot), same check.
3. control - safe control.toml writes (depends on 1 for the stub only; parallel with 2).
   Tests first (indexer/tests/dash_control.rs):
   (a) file with comments, `max_streams = 4`, `paused = false`, `fault_429_secs = 120`: set paused=true -> only that value changes (diff of the text = one line), comments and order kept, file parses as control::Control.
   (b) missing file + set max_streams=3 -> file created with only `max_streams = 3`.
   (c) file on disk does not parse -> Err Invalid, bytes unchanged.
   (d) file changes between read and rename (test hook between steps 5 and 6) -> Err Conflict, file has the other writer's bytes, no `.dash-new` left.
   (e) max_streams 0 and cap+1 -> Err OutOfRange, file unchanged.
   (f) symlinked control path -> target updated, link kept; permissions kept.
   Code: dash/control.rs per the spec's algorithm; Cargo.toml toml_edit.
   Check: `cd indexer && cargo test --test dash_control` then `ENG_ROLE=builder ENG_UNIT=control .engineering/check.sh` PASS.
4. server - `suix dash` HTTP, SSE, page (depends on 2 and 3).
   Tests first (indexer/tests/dash_server.rs, server on an ephemeral 127.0.0.1 port over a fixture store and temp history dir):
   (a) `--listen 0.0.0.0:0` and `[::]:0` -> start refused, exit code 2 path.
   (b) Host: evil.example -> 421 on every route; Host 127.0.0.1:port and localhost:port -> 200.
   (c) POST /api/control without token -> 403; with token and Origin http://evil.example -> 403; text/plain -> 403 (or 415); valid -> 200 and the file changed; max_streams cap+1 -> 400 and file unchanged; no Access-Control-* header on any answer.
   (d) GET /api/status has every Sample field of the spec; GET / contains the token and every element id the page binds (list kept in the test).
   (e) /api/events delivers a new event within 1.5 s of a watermark file change on the fixture store.
   (f) /api/history returns <= 1,440 buckets and none older than 24 h (injected clock).
   (g) a sampler tick p99 over 200 ticks <= 100 ms (logged as "tick p99" every minute at runtime). The fixture is a store with one started, unfinished chunk of 10,000 blob files plus a fresh live status, so store_bytes runs in tracked mode (cap::tracked stats every file of an open chunk, cap.rs:90-100). If p99 > 100 ms, add the per-chunk size cache the spec Design describes in dash/snapshot.rs within this unit.
   (h) count_429_window: after history.append(&sample), the server sets sample.archive.count_429_window = Some(history.count_429(sample.sampled_at_ms)) before broadcast and /api/status. Test: three ticks with live fetch_429_total 0, 2, 5 -> /api/status count_429_window = 5; restart the server on the same history dir -> still 5; it is never null after the first tick.
   (i) minute prune: with an injected clock, a record crosses now - 24 h and is gone from /api/history and count_429 without a restart (spec History "every minute: same prune").
   (j) control through the router (Architect, SIMPLIFY control, 2026-12-31T12:20+0700): one ControlWriter in shared state (Arc), called in spawn_blocking; handlers never build their own. Test: 50 rounds of two concurrent valid POSTs {"paused":true} and {"max_streams":3} on paused=false/max_streams=4 -> both 200, the file has both changes each round, no .dash-new left. Also: max_streams -1, 2.5, "3" -> 400, file unchanged; unparsable control.toml -> 409 with "fix control.toml by hand" in the body, file unchanged; WriteError mapping OutOfRange 400, Invalid 409, Conflict 409, Write 500.
   Code: dash/server.rs (axum, Host/Origin/token middleware, routes, SSE broadcast from the 1 s sampler, history append, minute prune), main.rs `Dash` arm with the flags of the spec, assets/index.html + app.js (layout from mockup c94c61c as reference; SVG charts from /api/history; pause copy from the spec; "applied by live/backfill" indicators; 429 note about counts while the dashboard was down).
   Check: `cd indexer && cargo test --test dash_server` then `ENG_ROLE=builder ENG_UNIT=server .engineering/check.sh` PASS; then manual smoke on the box: `suix dash --config <scratch suix.toml>` and `curl -s 127.0.0.1:8790/api/status | python3 -m json.tool` exits 0.
   Amended 2026-12-31T13:05+0700 (Architect, SIMPLIFY server): follow-up in one commit for unit server: simplify.md items 1-4, and the compliance A fix `b.start_ms > cutoff` at server.rs:430 with test (f2): ManualClock at now = k*60000, records at now-24h and at now -> /api/history has exactly 1,440 buckets. Same check.
   Amended 2026-12-31T13:46+0700 (Architect, ruling after server VERIFY c511fd9): two page follow-ups in one commit before the PR, unit server, same check:
   (k) indexer/src/dash/assets/index.html:49: `.kv` grid is `minmax(0, 1fr) auto`. The auto value column grows to its max-content first, so the Archive panel's long values (app.js:47, "4 streams (ceiling 4, in flight 0) · ok … · err …") squeeze the label column to ~0, and `overflow-wrap: anywhere` (index.html:50) breaks each label one character per line. Change it to `grid-template-columns: minmax(8em, 2fr) minmax(0, 3fr);`; keep dd `text-align: right; overflow-wrap: anywhere`. No other CSS change.
   (l) indexer/src/dash/assets/app.js:106: lag_cp <= 0 renders as `at tip (<lag_cp>, tip <age> s old)`, with age = (s.sampled_at_ms - s.live.tip_at_ms) / 1000 rounded to 1 s; lag_cp > 0 renders as today; null stays "—". /api/status keeps the signed value (spec.md:109; coverage.rs:155).
   Proof: the Verifier takes page screenshots at 548 px and 1280 px wide with mainnet live running. Every dt in Live, Backfill, Storage and Archive is on one or two lines, and Lag (checkpoints) shows "at tip (…)" when the tip is behind live_hi. Test (d)'s id list is unchanged.
5. done-dash - runtime done check and verify journey (depends on 4).
   scripts/done/07-dash.sh using scripts/done/lib.sh (start_bg, wait_for_log, coverage, SMOKE verdicts as in 01-06): runs R1-R10 of the spec's Done means against the running indexer (or a scratch store when `SCRATCH=1`), saves evidence under .engineering/evidence/monitoring-dashboard/, prints one PASS/FAIL line per requirement, exits non-zero on any FAIL and with SMOKE exit 3 when a shortcut flag is used (same rule as 01-05). R10's other-host step prints the exact curl for Thien to run from a second device and records his output file if given. Feature file dashboard.md: the browser journey (open page, check every panel against coverage, pause/resume, set streams, reload, kill dashboard).
   Check: `bash -n scripts/done/07-dash.sh` and `SCRATCH=1 SMOKE=1 scripts/done/07-dash.sh` on the box exits 3 (smoke verdict) with every step reached; `ENG_ROLE=builder ENG_UNIT=done-dash .engineering/check.sh` PASS.
   Amended 2026-12-31T13:05+0700 (Architect, SIMPLIFY server): 07-dash.sh takes DASH_LISTEN (default 127.0.0.1:8790) and passes it to `suix dash --listen`; every R10 curl/lsof uses its port. If anything already listens on that port before start, print FAIL naming the port and DASH_LISTEN and exit non-zero; never pick another port. R10's lsof check asserts the suix pid holds 127.0.0.1:<port> and no other listener exists on the port. On the box: DASH_LISTEN=127.0.0.1:18790 (0.0.0.0:8790 is held by an unrelated box process).
   Amended 2026-12-31T13:46+0700 (Architect, ruling after server VERIFY c511fd9): the R2 step of 07-dash.sh uses the source-time bracketing rule. Each of 10 rounds: A = GET /api/status, then C = `suix coverage --json` (record C_start, C_end), then poll for B = the first /api/status with sampled_at_ms >= C_end + 2000 AND live.tip_at_ms > C_end. The 2 s covers the 1 s status-file period (status.rs:2, :314) and the 1 s tick; tip_at_ms is when the tip request started (snapshot.rs:475-505). Pass when:
   - live_hi, stored_checkpoints, store_bytes and tip (C.fullnode_height): A <= C <= B;
   - ranges: same count as A or B, and every range boundary of C lies between the same boundary of A and B (upper ends A <= C <= B; a lower end moving down: B <= C <= A); missing then follows;
   - lag_cp: X.lag_cp = X.tip - X.live_hi for X in {A, B}, plus the tip bracket;
   - |lag_s(C) - lag_s(nearest of A, B)| <= 2.
   Log per round: C_start, C_end, B.sampled_at_ms and B.tip_at_ms. A round that cannot get a B within 10 s is FAIL, not skipped. This replaces the B.sampled_at > C_end-only rule (spec.md:171); Thien confirms it at the PR.
   Amended 2026-12-31T14:57+0700 (Architect, SIMPLIFY done-dash at 2795e90): with SCRATCH=0 the script runs on the store of SUIX_CONFIG with live, backfill and dash started and stopped by the script (Thien stops his own first; the script refuses while any suix live/backfill runs or the watermarks move, and restores control.toml on exit). SCRATCH=1 uses a scratch store. This replaces "against the running indexer". Follow-ups for unit done-dash in one commit, same check (simplify.md section 1 and 4):
   - F1 (blocking): refuse on `pgrep -fl 'suix( .*)? (live|backfill)( |$)'` or on a watermark mtime change during a 10 s watch (07-dash.sh after :668);
   - F2 (blocking): save control.toml at the start, restore it at the end and in an EXIT trap that keeps the exit code, and skip the restore with a note if Thien edited it;
   - F3: compare missing in R2 (07-dash.sh:366-373, same loop as :412-422);
   - F4: FAIL R2 when more than 2 of 10 rounds had a range-count change and so no boundary check (07-dash.sh:421-422, last line).
   Amended 2026-12-31T15:18+0700 (Architect, ruling on the Builder's F1-F4 draft): F3 is replaced. Missing is not bracketed on its own (a gap's ends move opposite to a range's ends, so smoke round 10 FAILed falsely). Instead, in each of A, B and C, missing must equal gaps(ranges, floor), the same algorithm as coverage::missing_ranges (coverage.rs:57, :122-125; the dashboard uses the same function, snapshot.rs:533-536), and C.floor must be in {A.floor, B.floor}. The boundary bracket runs on ranges only, and count_changed counts range-count changes only (F4 limit 2 of 10). F2's trap is `trap 'rc=$?; set +e; restore_control; (exit $rc); _on_exit' EXIT`, as in the draft. Details: simplify.md section 5.

## Parallel units
- control runs in parallel with snapshot after status merges: disjoint files (dash/control.rs, tests/dash_control.rs, Cargo.toml for toml_edit) vs (dash/snapshot.rs, alerts.rs, history.rs, tests/dash_snapshot.rs, tests/dash_history.rs). Only control touches Cargo.toml/Cargo.lock in that pair. Max 2 worktrees at once.
- status, server and done-dash are sequential.

## Risks
- The status writer runs inside the indexer: a panic or a returned error could stop live. Mitigation: not in the stop-on-error Service (live.rs:199-210), errors logged and swallowed, test 1(e). Rollback below removes it.
- Byte layer may not attach to the pinned sui_rpc::Client the way the framework attaches it to its own client (ingestion_client.rs:282-291). Then Unit status ships fetch_ok_total rate only and the Builder reports to Eng Lead for an Architect ruling (spec D6 runner-up); no silent swap.
  Resolved 2026-12-30: the Builder reported it (bytes_total null at 383e640); ruling under Unit 1: attach with tonic/tower direct deps (D6-A).
- AC2 is racy by nature: bracketing rule (spec Done means R2) needs Thien's confirmation at H2.
- Public full node rate limit for 1 GetServiceInfo/s: unverified; `--tip-every-s` fallback, fullnode_error shown on the page.
- store_bytes tracked vs recount can differ while a chunk is mid-write; bracketing in R2 catches a real drift; test 2(a) pins equality when quiet.
- Page JS is not covered by check.sh: covered by test 4(d) on ids and by the runtime journey.
- Two dashboards on one store would both append history to their own dirs and both write control.toml under the compare-before-rename rule: safe, but not a supported setup.
- Fix-round caps: 2 per unit, then REPLAN (.engineering/project.yaml:18-20).

## Proof
| Acceptance criterion (intent) | Spec R | Tests | Runtime (07-dash.sh / journey) |
| --- | --- | --- | --- |
| AC1 live_hi within 2 s | R1 | 4(e) | SSE timing vs watermark loop, 20 changes; screen capture |
| AC2 values equal coverage | R2, R11 | 2(a), 4(d) | bracketing x10 |
| AC3 free space within 1 % | R3 | 2(a) (injected FreeSpace) | vs `df -k` x5 |
| AC4 pause/resume | R4 | 3(a)(c)(d), 4(c) | diff, `paused=true` log lines, status control_applied, N frozen then advancing |
| AC5 stream count and cap | R5 | 3(e), 4(c) | `streams=N reason=control`, 400 on cap+1, hand edit `reason=cap` |
| AC6 alerts fire and clear | R6 | 2(d) | stop/start live; alert flags |
| AC7 history reload, 24 h cut | R7 | 2(f), 4(f) | reload after 10 min; dashboard restart; seeded 25 h segment |
| AC8 kill dashboard | R8 | 1(e) | kill -9 dash, live_hi advances, status files fresh |
| AC9 lag <= 60 with page open 10 min | R9 | 4(g) | coverage lag_s; tick p99; ps CPU |
| AC10 other host refused | R10 | 4(a)(b)(c) | curl from a second device; lsof; 0.0.0.0 refused |
| Constraint: stored data and behavior unchanged | R12 | 1(a); existing tests untouched | log grep strings of 01-06 still match |

Verify-skill journey (verify-sui-indexer-core, features/dashboard.md): start `suix live` and `suix backfill`, start `suix dash`, open http://127.0.0.1:8790, compare every panel with `suix coverage --json`, pause, watch backfill freeze and live keep going, resume, set streams to 2 then back, reload, restart the dashboard, kill it, confirm the indexer is unaffected.

## Rollback
- Stop `suix dash` (Ctrl-C or kill). The indexer does not depend on it.
- Revert the merged PR(s) for the units, newest first (server/done-dash, then control/snapshot, then status). Reverting status removes the status writer and counters; the indexer returns to today's behavior.
- Leftover files are inert: `_suix/status-live.json`, `_suix/status-backfill.json` (plus a possible `.new`) in the store, and `~/.suix-dash/history/`. Thien may delete them by hand; nothing reads them after the revert. No stored checkpoint, watermark, state.json or chunks.tsv is touched, so there is no data rollback.
- If a page click left control.toml in an unwanted state: edit it by hand as today; the processes apply it within 10 s.

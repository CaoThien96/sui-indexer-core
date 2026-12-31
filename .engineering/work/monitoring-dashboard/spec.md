# Spec: Monitoring dashboard for sui-indexer-core (from intent.md 2026-12-29)
Status: proposed (needs H2: new-architecture, security)
Author: Eng Architect · Date: 2026-12-30 21:20 UTC+7 · Intent: .engineering/work/monitoring-dashboard/intent.md at f26bbf4 (PR #17) · Restate: restate.md (confirmed by Thien)

## Requirements
- R1 (AC1): with `suix live` running and the page open, a new `live_hi` appears on the page within 2 s of the live watermark changing.
- R2 (AC2): tip, live_hi, lag in checkpoints, stored and missing ranges, stored_checkpoints and store_bytes on the page equal `suix coverage --json` taken at the same moment (bracketing rule in Done means); lag_s within 2 s.
- R3 (AC3): free space on the page = statvfs free bytes of the store volume, within 1 % of `df` on store_dir.
- R4 (AC4): Pause and Resume write `paused` to control.toml, keep every other key and comment, and never leave a file that fails to parse. Pause stops archive fetches only; the page says so.
- R5 (AC5): the stream control writes `max_streams = N` for N in 1..=max_streams_cap; the server refuses N outside that range and leaves the file unchanged.
- R6 (AC6): alerts on the page: lag_s > 60, store_bytes >= 90 % of store_max_bytes, free < 10 GB. Each fires while over and clears when back under.
- R7 (AC7): 24 h history of the sampled values; survives a page reload and a dashboard restart; nothing older than 24 h is shown.
- R8 (AC8): the dashboard being down, crashing or restarting never stops or changes `suix live` / `suix backfill`; a failing status write never stops an indexer process.
- R9 (AC9): with the dashboard open 10 min, coverage lag_s <= 60 at the end. Budget: dashboard tick p99 <= 100 ms, dashboard average CPU <= 5 % of one core, the indexer status writer does no fsync.
- R10 (AC10): the dashboard listens on loopback only; another host gets no answer; controls refuse requests that do not come from the dashboard's own page.
- R11 (Scope): every Scope value is on the page: live (tip, live_hi, lag_s, lag_cp), backfill (progress, current chunk, ranges, missing, floor, l0), storage (store_bytes vs store_max_bytes and backfill_max_bytes, free), processes (running/stopped + latest error, each of live and backfill), archive (streams, 429 count in window, download rate), control values (paused, max_streams).
- R12 (Constraints): stored checkpoints, their files and their format are untouched; indexing behavior is unchanged (only new counters and a status file); the existing indexer tests pass unchanged.

## Answers to intent open questions 1-7
1. Data source: hybrid. The dashboard reads the store's existing files with suix's own code (state.json, live and chunk watermarks, chunks.tsv: the same functions `suix coverage` uses, indexer/src/coverage.rs:82-147), plus a new per-process status file `_suix/status-live.json` / `_suix/status-backfill.json` for in-memory values, plus statvfs (indexer/src/cap.rs:157-172) and the full node tip (coverage::fullnode_height, coverage.rs:161-170). Not `suix coverage --json` polling, not the prometheus registries (table D1).
2. Stream count, 429 count, download rate, latest error, running/stopped: all from the status file. Streams = Throttle::limit()/in_flight()/pause_remaining() (throttle.rs:109-122). New monotonic counters in Throttle::run (throttle.rs:243-253): fetch_ok_total, fetch_429_total (exactly when is_429 is true, throttle.rs:257-265), fetch_err_total. Download rate from a new archive byte counter (table D6). Latest error from a tracing layer that keeps the last WARN/ERROR event. Running/stopped from heartbeat + pid + an exit record (Design, "Process state").
3. History: owned by the dashboard, outside the store: one JSON line per 1 s sample in hourly segment files under `--history-dir` (default `~/.suix-dash/history`), loaded into memory on start. Survives page reload and dashboard restart; segments older than 24 h are deleted by the dashboard (its own files only) (table D4).
4. Control writes: read-modify-write with toml_edit (keeps other keys and comments), new text validated by suix's own `control::Control` parser (control.rs:18-31, deny_unknown_fields), written to a temp file in the same dir, compare-before-rename against the bytes read at start (409 if a hand edit landed), atomic rename, dir fsync. An unparsable file on disk is never overwritten (409). One writer at a time inside the dashboard (table D5).
5. Localhost only: bind 127.0.0.1 only and refuse a non-loopback `--listen` at start (exit 2); Host header allowlist (DNS rebinding); POST needs the per-start token embedded in the page plus a same-origin Origin header and `Content-Type: application/json`; no CORS headers (table D7).
6. Refresh cost: the dashboard never runs `suix coverage` and never recounts the store per tick. Per 1 s tick it reads two status files, the live watermark, the chunk watermark files and chunks.tsv (both cached by mtime/size), one statvfs, and at most one in-flight GetServiceInfo. store_bytes uses the cap::tracked formula (cap.rs:80-106) with live's own counter from the status file; a full cap::recount runs only when live is not running, at most once per 60 s on a blocking thread (Design, "store_bytes"). Measured by R9.
7. Stack: Rust, a `suix dash` subcommand in the indexer crate: axum 0.8.3 (already in indexer/Cargo.lock:556-557), Server-Sent Events, one static HTML/JS/SVG page embedded with include_str!; no npm, no new toolchain (tables D2, D3).
8. (Thien at PR review, not the Architect's) The BA defaults are carried as defaults and made overridable by flags: page-only alerts, thresholds 60 s / 90 % / 10 GB, 24 h history. See Questions for Thien.

## Options considered
Criteria for every table, in order: (1) the acceptance criteria can pass on Thien's Mac; (2) no change to indexing behavior or stored data, and the indexer never depends on the dashboard; (3) no extra load that risks the 60 s lag; (4) fewest new tools and dependencies (this project already lost a replan to C build dependencies: docs/decisions.tsv replan-1 rows, 2026-12-10); (5) the same numbers as `suix coverage` by construction.

### D1. Data source
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: store files read with suix code + per-process status file + statvfs + tip RPC | Same functions as coverage for ranges, missing, live_hi, lag_s (coverage.rs:82-147), so R2 holds by construction; the status file carries what exists only in memory (streams: throttle.rs:36-48; no 429 counter or rate exists today). Writing a ~1 KB file per second follows the live_bytes counter pattern already in `_suix/` (store.rs:202-213, live.rs:249-256) | Small indexer change (counters, status writer, tracing layer). A new file contract between two processes, versioned `v: 1` | chosen |
| B: run `suix coverage --json` every 1 s + parse logs | No indexer change | Each run recounts the store: read_dir over a flat dir of one file per checkpoint (cap.rs:51-63, store.rs:172-185), about 520k files at 50 GB / 96.3 KB per cp (docs/spec.md:102), plus one full node call (coverage.rs:151-159). Logs go to stderr only (main.rs:62-68), and a 429 is logged only when the stream count changes (throttle.rs:51-56, 174-179), so a log count undercounts. No download rate anywhere | rejected: fails Q2 and Q6 |
| C: serve the prometheus registries over HTTP from each suix process | Registries exist (live.rs:133,177; backfill.rs:86,250) | Adds a listening socket to each indexer process (a second trust boundary, two ports). Backfill builds a new registry per chunk (backfill.rs:250), so counters reset per chunk. total_ingested_bytes stays 0 for suix because the byte layer is attached only in IngestionClient::with_grpc (framework ingestion_client.rs:276-291), while suix uses from_trait (live.rs:90-107). Still needs the same new counters | runner-up: wins if Thien later wants Prometheus/Grafana or scraping from another machine |

### D2. Dashboard stack
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: Rust `suix dash` subcommand in the indexer crate, axum + SSE, one embedded HTML/JS/SVG page | Reuses coverage, cap::tracked, cap::free_bytes, control::Control, FsStore::open_read_only, fullnode_height, so the numbers match coverage. axum 0.8.3, tokio-stream 0.1.17, toml_edit 0.19.10, tower-http 0.6.8 are already in indexer/Cargo.lock (:556, :5866, :5950, :6047), so no new crate source. check.sh already runs clippy/check/test/build on this crate (.engineering/project.yaml:12-15) | Page JS is not linted by check.sh (project.yaml commands are cargo only and human-owned); covered by server tests on the served HTML and by the runtime verify | chosen |
| B: separate TypeScript app (Vite + React + a chart lib, npm) | Rich UI toolkit | Coverage, ranges, cap and control logic re-implemented in TS (two sources of truth for R2), gRPC to the full node from Node needs protos; adds npm to a cargo-only check.sh that agents may not edit | runner-up: wins when the later token-pages intent (docs/intent.md:24) needs a real frontend; the JSON API here can serve it |
| C: Prometheus + Grafana (free, in OrbStack) | 24 h history and charts for free | Needs D1-C; Grafana cannot write control.toml without a custom plugin; three more processes on a 16 GB Mac | rejected |

### D3. How values reach the page
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: one 1 s sampler in the server, pushed by Server-Sent Events (EventSource, auto-reconnect) | Worst case from watermark change to screen = one sampler period (<= 1 s) plus render, inside R1's 2 s; the sampler runs with no page open, so history keeps growing | One long-lived GET per tab | chosen |
| B: page polls GET /api/status every 1 s | Simplest | Sampler phase + poll phase = up to 2 s before render, no margin for R1 | runner-up: wins if SSE misbehaves in Thien's browser; same JSON, only the transport changes |
| C: WebSocket | Two-way | Nothing needs two-way; controls are POSTs | rejected |

### D4. History store (intent Q3)
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: hourly JSONL segments in the dashboard's own dir + in-memory ring | No new dependency; append-only, a torn last line after a crash is skipped; 86,400 samples x ~300 B = ~26 MB/day on disk, ~17 MB in memory; survives reload and restart; pruning = deleting whole segment files older than 24 h | Downsampling for charts is done in code | chosen |
| B: SQLite (rusqlite, bundled) | Easy queries and pruning | rusqlite is not in Cargo.lock; bundled SQLite is a C build on top of the C deps that already cost a replan (docs/decisions.tsv replan-1) | runner-up: wins if history must go beyond 24 h or needs ad-hoc queries |
| C: memory only | Trivial | Lost on dashboard restart (intent Q3 asks for survival) | rejected |

### D5. Control write path (intent Q4)
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: dashboard edits control.toml: toml_edit read-modify-write, validate with control::Control, temp + compare-before-rename + atomic rename | Same effect as a hand edit (intent Scope); both processes already re-read it every 5 s (control.rs:16, 46-73) and keep last good values on a parse error (control.rs:65), so validating before rename removes the silent-stop risk (intent Risks) | A hand save in the sub-millisecond window between the compare and the rename is overwritten (residual, see Concerns) | chosen |
| B: a control endpoint inside each suix process | Immediate apply | Changes the indexer, adds sockets, two processes to reach; intent non-goal "any change to indexing behavior" | rejected |
| C: a separate overrides file merged by suix | No races with hand edits | Indexer change; two files to reason about | runner-up: wins if hand edits and page edits collide in practice |

### D6. Download rate measurement
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: count archive gRPC response body bytes with a request layer on the archive sui_rpc::Client, same mechanism as the framework (ingestion_client.rs:282-291, ingestion/byte_count.rs) | Real wire bytes = "download rate" | byte_count.rs is pub(crate) (ingestion/mod.rs:40), so suix carries its own ~60-line copy; needs sui-http as a direct dep at the pinned rev (already in Cargo.lock:5312) | chosen |
| B: rate of fetch_ok_total (checkpoints/s from the archive) | Exact and free once D1-A counters exist | Not bytes | runner-up and always shown next to A: wins if the layer cannot attach to the pinned sui_rpc::Client; the Builder reports that instead of switching silently |

### D7. Localhost-only access (intent Q5)
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: bind 127.0.0.1, refuse non-loopback --listen, Host allowlist, token + Origin + JSON content type on POST | Another host cannot connect (R10); a web page Thien visits cannot drive the controls by CSRF or DNS rebinding | A few lines of middleware | chosen |
| B: bind 127.0.0.1 only | Stops other hosts | Any site in Thien's browser can POST to 127.0.0.1 (CSRF) or rebind DNS to it | rejected |
| C: Unix domain socket | No TCP at all | Browsers cannot open it without a proxy | rejected |

### D8. Full node tip
| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: dashboard calls GetServiceInfo (coverage::fullnode_height) once per tick, at most one in flight, 2 s timeout, back off to 5 s after an error | Same call as coverage (coverage.rs:151-170), so lag_cp matches | ~86,400 small unary calls/day from Thien's IP to the public full node; its rate limit is unverified | chosen |
| B: tip every 5 s | 5x fewer calls | Tip on the page up to 5 s stale (~20 cp at 4.15 cp/s, docs/spec.md:102); breaks the 1 s refresh decision | runner-up: wins if the full node answers 429 to A (flag `--tip-every-s`) |

## Design
Existing patterns followed: subcommands in main.rs (main.rs:25-58), aux tasks spawned next to the indexer (live.rs:199-209), small files in `_suix/` (store.rs:202-213), and the config read with Config::load (config.rs:63-78).

### Status file (new, written by suix live and suix backfill)
Path `<store_dir>/_suix/status-<role>.json`, role = live | backfill. Rewritten every 1 s: write `status-<role>.json.new`, then rename over the final name. No fsync (telemetry). The temp name must not contain `.tmp-`: scripts/done/02-kill9.sh:73-77 fails on any `*.tmp-*` in the store (lib.sh:296). Readers ignore unknown fields; a missing or unparsable file = "no status".
```
{ "v": 1, "role": "live", "pid": 4242, "started_at_ms": 0, "updated_at_ms": 0,
  "state": "running" | "exited",
  "exit": null | { "at_ms": 0, "reason": "stopped" | "disk: <stop>" | "cap reached: <stop>" | "complete" | "error: <first line>" },
  "last_error": null | { "at_ms": 0, "level": "WARN" | "ERROR", "message": "<= 500 chars" },
  "archive": { "streams": 4, "ceiling": 8, "in_flight": 3, "paused": false, "pause_left_ms": null,
               "fetch_ok_total": 0, "fetch_429_total": 0, "fetch_err_total": 0, "bytes_total": 0 },
  "control_applied": { "max_streams": null, "paused": false } | null,
  "live": { "live_bytes": 0 },                                  // role live only
  "backfill": { "floor": 0, "plan_chunks": 0, "chunk": { "lo": 0, "hi": 0, "resume_from": 0 } | null } } // role backfill only
```
Rules: the writer never returns an error to the indexer (a failed write logs one WARN per minute and retries next second); it is not placed in the Service whose task error stops live (live.rs:258-276 uses that path to stop on disk cap). Every return from main writes state=exited with the reason (live.rs:150-152, backfill.rs:136-166 outcomes; error = first line of the error chain). kill -9 leaves state=running with a stale updated_at. Counters are per process start (pid, started_at_ms identify the instance).

### Dashboard (`suix dash [--listen 127.0.0.1:8790] [--history-dir ~/.suix-dash/history] [--alert-lag-s 60] [--alert-store-pct 90] [--alert-free-bytes 10000000000] [--tip-every-s 1]`)
Reads the same `--config` suix.toml as the indexer (store_dir, control_path, fullnode_url, store_max_bytes, backfill_max_bytes, max_streams_cap). Opens the store read-only (store.rs:106-125); writes only control.toml (on a click) and its own history dir.

Sample (one per second, built by the sampler, pushed by SSE `/api/events`, also at GET `/api/status`): `sampled_at_ms`, live {tip, tip_at_ms, fullnode_error, live_hi, live_hi_timestamp_ms, lag_s, lag_cp}, coverage {l0, floor, ranges, missing, stored_checkpoints}, backfill {progress (below), current chunk}, storage {store_bytes, store_bytes_source: tracked|recount, store_max_bytes, backfill_max_bytes, free_bytes}, processes {live, backfill: state (below), last_error, exit}, archive {per process: streams, ceiling, in_flight, paused, pause_left_ms; 429 count in window; download_bps; fetch_cps}, control {file: paused, max_streams, parse_error; applied_by_live, applied_by_backfill}, alerts [{id, firing, value, threshold}].

- lag_s = now - live watermark timestamp_ms_hi_inclusive, same formula as coverage.rs:127-143; lag_cp = tip - live_hi.
- store_bytes: when the live status is fresh, cap::tracked(store, l0, live.live_bytes) (cap.rs:80-106), with sizes of files below a chunk's committed watermark cached (files are immutable once committed). Otherwise cap::recount (cap.rs:49-78) at most once per 60 s on a blocking thread, value cached; `store_bytes_source` says which.
- free_bytes = cap::free_bytes(store_dir) (statvfs f_bavail x f_frsize, cap.rs:157-172; `df` "Avail" uses the same fields).
- Process state per role: missing file = "never started"; state=exited = "stopped: <reason>"; state=running and pid alive and updated_at within 3 s = "running"; running but pid gone = "stopped (no exit record: killed or crashed)"; pid alive but updated_at older than 3 s = "not responding". Latest error shown = last_error (or the exit error).
- Control panel: file values come from re-reading control.toml each tick; "applied" = each running process's control_applied equals the file. Copy on the page: "Pause stops archive fetches only (backfill and live gap fill). The live full node stream keeps running, so live_hi can keep advancing while paused." (intent Decisions line 64, throttle.rs:7, live.rs:8-11).
- Alerts (defaults from intent Decisions, overridable by flags): lag_s > alert-lag-s; store_bytes >= alert-store-pct % of store_max_bytes; free_bytes < alert-free-bytes. No hysteresis: firing exactly while over (AC6). lag_s is None (no live watermark yet) = lag alert firing with value "no live data".

### Backfill progress (precise)
Target range T = [floor, l0 - 1], the range chunks::plan covers (chunks.rs:46-58); l0 and floor from `_suix/state.json` (store.rs:188-200; floor is written there by floor::resolve, floor.rs:150-154).
- Denominator D = l0 - floor (checkpoints in T).
- Numerator N = checkpoints in T covered by committed chunk watermarks: sum over the merged ranges [lo, checkpoint_hi_inclusive] of every `checkpoint_blob@bf-<lo>` watermark (coverage.rs:95-121), clipped to T. A partial chunk counts up to its committed watermark only; files above a watermark are not counted (they are not "stored" in coverage's sense). Live's range [l0, live_hi] is outside T and never counts.
- progress = N / D, shown with 4 decimals plus "N of D checkpoints"; finished chunks = chunks.tsv rows / plan length (chunks.rs:114, 137-153).
- Current chunk (from the backfill status, else the highest-lo chunk with a watermark and no chunks.tsv row): [lo, hi], committed wm, chunk_pct = (wm - lo + 1) / (hi - lo + 1), 0 when no watermark.
- floor unknown (state.json has no floor yet) or no state.json: progress = "not started" (no percentage); ranges and missing still shown as coverage would.
- Cap: the 50 GB cap makes 100 % unreachable (docs/spec.md:117: ~360k of ~292M checkpoints), so the page also shows "backfill budget": store_bytes vs backfill_max_bytes, and the backfill exit reason "cap reached: ..." when it stopped there (backfill.rs:151-165).
- Missing ranges = coverage's `missing` (inside [floor or lowest stored, live_hi], coverage.rs:121-126), so the page lists the live gap too.

### 429 window (precise)
- Length: trailing 24 h ending at the sample time (same window as history).
- What counts: each archive fetch attempt answered with a rate limit, exactly when throttle::is_429 is true inside Throttle::run (throttle.rs:243-265): every framework retry attempt passes through Throttled::checkpoint (throttle.rs:286-288) and counts once. Both live and backfill are summed; `suix verify-chunk` writes no status file and is not counted. 429s injected by the fault build count too (the fault layer sits under the throttle, live.rs:97-102), which is how the done check forces them.
- Source: fetch_429_total in each status file (monotonic per process instance).
- Per sample the dashboard stores delta429 per role: same (pid, started_at_ms) and value >= previous = value - previous; new instance = full value. The 24 h count = sum of stored deltas with sampled_at in the window. Per-hour bars on the chart.
- Restarts: deltas are in the history segments, so the count survives page reload and dashboard restart. 429s of a still-running process that happened while the dashboard was down land in the first sample after it comes back. 429s of a process instance that started and exited entirely while the dashboard was down are not counted (stated under the number on the page).
- Download rate uses the same delta rule on bytes_total and fetch_ok_total, averaged over the last 10 s.

### History
One JSON line per sample (the numeric fields charted plus the per-role deltas) appended to `<history-dir>/YYYYMMDD-HH.jsonl` (UTC hour), no fsync. On start: load segments that overlap the last 24 h, skip a torn last line, delete segments whose hour ended more than 24 h ago; every minute: same prune. GET `/api/history` returns 60 s buckets for the last 24 h (1,440 points per series: max lag_s, last store_bytes, last free_bytes, mean download_bps, mean streams, sum of 429). The page fetches it on load, then extends charts from SSE. Samples older than now - 24 h are never returned.

### HTTP surface (loopback only)
GET `/` (page with per-start token), GET `/api/status`, GET `/api/events` (SSE), GET `/api/history`, POST `/api/control` body `{"paused": bool}` or `{"max_streams": int}`. Every request: Host must be `127.0.0.1:<port>` or `localhost:<port>`, else 421. POST also: header `X-Suix-Dash-Token` equals the token, Origin (if present) is `http://127.0.0.1:<port>` or `http://localhost:<port>`, Content-Type `application/json`; else 403. No CORS headers. Answers: 200 with the new file values; 400 value out of range (max_streams not an integer in 1..=max_streams_cap); 409 file changed on disk during the write or file on disk does not parse (message says "fix control.toml by hand"); 500 write error.

### Control write algorithm
Serialized by a mutex. (1) Read bytes B0 of the resolved control path (symlink target; missing file = empty). (2) If B0 is non-empty and does not parse as control::Control: 409, write nothing. (3) Edit with toml_edit (keeps other keys, comments, order). (4) Parse the new text as control::Control; if it fails, 500 and write nothing. (5) Write `<name>.dash-new` in the same directory with B0's permissions, fsync it. (6) Re-read the path; if bytes != B0: delete the temp, 409. (7) Rename over the path, fsync the directory. (8) Return the values parsed from the new text.

## Risk classes
Mark every class this change touches. Any mark means the human approves this spec (gate H2,
`eng-approve spec <slug>`) before the plan is built. migration and money are one-way doors:
never auto-merged at any autonomy level.
- [x] new-architecture (a new service, store, queue, framework or module boundary)
- [ ] migration (schema or data migration, backfill, format change of stored data)
- [x] security (auth, permissions, secrets, crypto, input handling at a trust boundary)
- [ ] money (payments, billing, pricing, invoices, refunds)
- [ ] public-api (an API, SDK, CLI, schema or event other teams or users depend on)

Why each:
- new-architecture, marked: a new long-running process with an HTTP server (`suix dash`), a new store (history segments), and a new file contract between the indexer and the dashboard (status-<role>.json v1).
- security, marked: a local HTTP server that takes browser input and writes control.toml, which changes a running indexer. Every web page Thien opens can send requests to 127.0.0.1, so this is input handling at a trust boundary even with loopback binding (D7).
- migration, not marked: no stored checkpoint, watermark, state.json, chunks.tsv or live_bytes file changes format or content; the status files are new, ephemeral and ignored by every existing reader (coverage reads named files only: coverage.rs:82-147; cap counts only `*.binpb.zst` in the store root: store.rs:172-185). The history store is new data, not a migration of existing data.
- money, not marked: no spending; free tools only.
- public-api, not marked: the HTTP API is loopback-only for one user's browser, and the status file and `suix dash` subcommand are internal to this repo (`publish = false`, indexer/Cargo.toml:5). No other team or user depends on them.
H2 is needed: spec_needed is true when any class is marked (.engineering/hooks/guard.py:417-431). risk_tier is medium (.engineering/project.yaml:7).

## Out of scope
- Remote access, accounts, login, TLS; notifications outside the page (intent Non-goals).
- Starting or stopping suix processes, deleting indexer data, editing suix.toml from the page.
- Decoded token data or token pages.
- Any change to AIMD, pause semantics, cap logic or what gets stored. Log lines the done checks grep (throttle.rs:55, 133-136, 176-179; backfill.rs:153,163) stay byte-identical.
- History beyond 24 h; Prometheus/Grafana export.

## Done means
Runtime evidence on Thien's Mac with `suix live` and `suix backfill` running, saved under .engineering/evidence/monitoring-dashboard/ (gitignored, .gitignore:4) by the done-check script of plan Unit 5.
- R1: `curl -N /api/events` logged with arrival times next to a 0.2 s loop reading the live watermark file (the source coverage uses for live_hi, coverage.rs:87-88); for 20 consecutive live_hi changes, event arrival - watermark change <= 2 s. Screen capture of the page during the run. (`suix coverage --json` itself takes too long to time 2 s against; it is used for equality in R2.)
- R2: source-time bracketing, 10 rounds: A = GET /api/status; C = `suix coverage --json` with its start and end times C_start, C_end; B = the first GET /api/status with sampled_at_ms >= C_end + 2000 and live.tip_at_ms > C_end, taken within 10 s of C_end (no such B: the round fails). The 2 s cover the 1 s status-file period and the 1 s sampler tick; tip_at_ms is when the dashboard's tip request started, so the tip in B was asked for after coverage asked for its own. Pass when, in every round: for live_hi, stored_checkpoints, store_bytes and the tip (coverage fullnode_height): A <= C <= B; C has as many ranges as A or B, and when A, B and C have the same number of ranges every range boundary of C lies between the same boundary of A and B (upper ends A <= C <= B, a lower end moving down B <= C <= A), with at most 2 of the 10 rounds allowed a range-count change (and so no boundary check); in each of A, B and C, missing is exactly the gaps between its own ranges from floor (or the lowest stored checkpoint when floor is unset) up to its top range's upper end, and C.floor equals A's or B's floor; lag_cp = tip - live_hi in A and in B; |lag_s(C) - lag_s(A or B, whichever is nearer in time)| <= 2. Each round logs C_start, C_end, B.sampled_at_ms and B.tip_at_ms. Unit test: on a fixture store with no writers, the sample equals coverage::fast_report field for field and store_bytes equals cap::recount.
- R3: free_bytes on /api/status vs `df -k <store_dir>` Avail x 1024, within 1 %, 5 rounds.
- R4: click Pause (headless browser or curl with the token): `diff` of control.toml before/after shows only the paused line; within 10 s both logs show `paused=true` (throttle.rs:133-136) and both status files show control_applied.paused = true; backfill N unchanged over 60 s after a 30 s settle. Resume: N advances within 120 s. Unit tests: comments and unknown order kept; fault keys kept; invalid file not overwritten (409); concurrent change detected (409).
- R5: set N for N in {1, cap}: file has `max_streams = N`, log `streams=N reason=control` within 10 s, status archive.streams = N. POST cap+1 and 0: 400 and file bytes unchanged. Hand-edit max_streams = cap+5: log `reason=cap` and streams = cap (existing behavior, throttle.rs:138-149), page shows the file value and the applied value.
- R6: lag: SIGTERM `suix live`; within 70 s the lag alert fires; restart live; it clears once lag_s <= 60. Store: restart the dashboard with `--alert-store-pct` just below the current percentage: fires; default: clears. Free: `--alert-free-bytes` above current free: fires; default: clears. Unit tests on threshold boundaries (60 vs 60.1 s, exactly 90 %, exactly 10 GB).
- R7: after 10 min open, reload: charts still hold the pre-reload samples (GET /api/history count >= 600 s of buckets). Restart the dashboard: same. Seed a segment with samples 25 h old: not returned and the segment file is deleted. Unit test with an injected clock.
- R8: kill -9 the dashboard: live_hi advances across two coverage runs 30 s apart and both status files keep updating. Unit/integration test: an unwritable status path does not stop a live run on the fixture store.
- R9: 10 min with the page open: coverage lag_s <= 60 at the end; dashboard log line "tick p99" <= 100 ms; `ps -o %cpu` average of `suix dash` <= 5.
- R10: from another host on the LAN: `curl -m 5 http://<mac-ip>:8790/` fails to connect; `lsof -nP -iTCP:8790 -sTCP:LISTEN` shows 127.0.0.1 only; `suix dash --listen 0.0.0.0:8790` exits 2; `curl -H 'Host: evil.example' http://127.0.0.1:8790/api/status` = 421; POST without token or with a foreign Origin = 403.
- R11: screenshot shows every listed value; server test checks every Sample field is present in /api/status JSON and every element id in the page.
- R12: `git diff origin/main -- indexer/tests/` shows no change to existing test files; check.sh PASS; the done-check logs grep strings above still match.

## Concerns flagged
- Security: CSRF and DNS rebinding against 127.0.0.1 handled by D7; the token is per process start and only in the page HTML. No secrets in status, history or the page (status holds counters and error text; error text from the framework could contain URLs from suix.toml, which holds no secrets: config/suix.example.toml).
- Data: control.toml has a sub-millisecond window between the compare and the rename where a hand save is lost (last writer wins); the page shows the file's real values within 1 s, so a lost edit is visible. Symlinked control.toml is written through to its target.
- Data: nothing deletes indexer data. The dashboard deletes only its own history segments older than 24 h.
- Load: one GetServiceInfo per second to the public full node is unverified against its rate limit; fallback `--tip-every-s`. Live's stream is a separate connection.
- Indexer risk: the status writer and tracing layer run inside live and backfill. They must never error into the indexer's task graph (Design, Status file rules). Existing tests stay unchanged (R12).
- R2 wording: "equal at the same moment" cannot hold literally while live adds ~4 cp/s (docs/spec.md:102) and coverage takes time to run, so Done means uses the bracketing rule. Thien confirms at H2.
- UX: pause looks like it should stop live; the page copy says it does not.
- Cost: none, free tools only.

## Decisions on open questions from intent.md
- Q1-Q7: answered above ("Answers to intent open questions 1-7"); logged in decisions.tsv.
- Q8 (Thien at PR review): carried as defaults behind flags; see Questions for Thien.

## Questions for Thien (at H2 review)
1. Keep the BA defaults: page-only alerts; lag > 60 s, store >= 90 % of 50 GB, free < 10 GB; 24 h history? (intent Q8)
2. Accept the bracketing rule for AC2 ("same moment" = coverage value lies between two dashboard samples taken before and after it)?

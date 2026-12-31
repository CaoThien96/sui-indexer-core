# Simplify: monitoring-dashboard unit server (diff 620a0d9..b43f368)
Architect, 2026-12-31T13:05 UTC+7. All path:line refer to b43f368. Callers were checked with `git grep -n <name> b43f368 -- indexer/`. No build was run (5.4 GB free). The evidence is the Builder's logs in /workspace/md-server-logs/:
- check.log: RESULT PASS, scope 7 files.
- test-default.log:114: dash_server 11 passed.
- smoke.txt.
The control unit's simplify content is in git at a6be952.

## Rulings
1. app.js is inlined into the page at serve time (server.rs:76-77, :275-277; index.html:238-239): **accept**.
   - Spec Stack (spec.md:26) asks for "one static HTML/JS/SVG page embedded with include_str!". The HTTP surface (spec.md:138) lists exactly five routes, and router() has exactly those five (server.rs:364-373). A /app.js route would be a sixth route outside the spec.
   - Both files are still separate in the repo, as plan unit 4 Code asks.
   - Safe to splice: app.js has no `</script` (`git show b43f368:indexer/src/dash/assets/app.js | grep -c "</script"` = 0). The token is substituted before the JS is inserted (:276-277), so app.js cannot pick up the token placeholder by accident. app.js reads the token from the meta tag (app.js:5; index.html:6).
2. --listen accepts only 127.0.0.1:<port> (server.rs:95-101): **accept**.
   - Spec says "bind 127.0.0.1 only and refuse a non-loopback --listen" (spec.md:24). It is enforced twice:
     - main.rs:160 refuses before the config is read (exit 2, test a).
     - Dash::start at server.rs:267 also refuses, for library callers.
   - Allowing 127.0.0.2 or [::1] would also break the Host and Origin allowlists, which are built only for 127.0.0.1:<port> and localhost:<port> (server.rs:279-283). Every request would get 421.
   - `--listen localhost:8790` fails SocketAddr parsing and is refused with the loopback message. That is acceptable.
3. /api/history drops buckets that start before now − 24 h (server.rs:423-431): **accept the place (server.rs), but the bound is still off by one. See compliance A.**
   - history.rs:323 keeps records with now − t ≤ 24 h, so the oldest bucket can start up to 59.999 s before the cutoff. Dropping it in server.rs keeps History::buckets unchanged for its other callers (tests/dash_history.rs:35, 47, 68, 77, 106).
   - Spec says "Samples older than now - 24 h are never returned" (spec.md:135). A partial edge bucket would contain such a sample.
4. The 409 conflict message also says "fix control.toml by hand", and the 500 message does not say "nothing written" (server.rs:126-141): **accept**.
   - Spec API (spec.md:138) gives one parenthetical, "(message says "fix control.toml by hand")", after both 409 causes. Using it for both is the safer reading. The conflict text also says "try again" first, which is the usual fix.
   - The 500 wording follows the control ruling (compliance C at a6be952): a directory fsync failure can happen after the rename. The message points to the page's live values instead.
5. archive-429-note and pause-copy are bound by JS (app.js:145, :152; index.html:202, :218): **accept**.
   - The spec copy stays as static HTML text, so it is visible without JS.
   - JS only hides the 429 note while count_429_window is null, which happens only before the first tick (server.rs:199), and highlights the pause callout while paused.
   - Test (d) keeps a list of every id the page binds, so binding these two ids keeps that list honest.
6. axum 0.8.3 with default-features = false and features http1, json, tokio; tokio-stream 0.1.17 with sync (Cargo.toml diff): **accept**.
   - The axum 0.8.3 source in ~/.cargo/registry shows:
     - `response::sse` and `Sse` are gated only on "tokio" (src/response/mod.rs:7-8, :30-31).
     - `axum::serve` is gated on tokio plus http1 or http2 (src/serve/mod.rs).
     - `Json` is gated on "json".
     - `middleware::from_fn_with_state`, Html, State and Bytes need no feature.
   - BroadcastStream is behind tokio-stream's cfg_sync (src/wrappers.rs:16-18). StreamExt's chain, filter_map and map are ungated.
   - Features left out (query, form, matched-path, original-uri, tracing, tower-log, http2, ws) are not used.
   - Proof that SSE works with this set:
     - test e_events_deliver_a_watermark_change_within_1_5_s passes (test-default.log:111).
     - The smoke run got "sse events in 3 s: 4" (smoke.txt).
   - HTTP/1 only is fine for one local tab. The browser's limit of 6 connections per origin leaves room for the one SSE stream.
7. Plan unit 4 test (j) exists and covers what the plan asks:
   - The shared writer is `writer` in AppState (server.rs:157, built once at :288). It is called in spawn_blocking (server.rs:482-486). No handler builds a ControlWriter: `git grep -n "ControlWriter::new" b43f368 -- indexer/src` finds only :288.
   - 50 rounds of concurrent POSTs: tests/dash_server.rs:928-945, on a multi_thread runtime with 4 workers. Both POSTs get 200, both changes land, and no .dash-new is left.
   - Values that are not a usize: tests/dash_server.rs:948-964 sends -1, 2.5, "3", 0 and malformed bodies. All get 400 and the file is unchanged.
   - Error mapping: tests/dash_server.rs:920-926 checks OutOfRange 400, Invalid 409, Conflict 409 and Write 500 through status_for. Invalid → 409 with "fix control.toml by hand" also goes through the router (:966-972).
   - Gap: Conflict and Write are checked only through status_for, not through the router. That is acceptable: control() maps every error through that one function (server.rs:491), and test (d) of unit control covers Conflict at the writer.
   - Both j tests pass (test-default.log:105, :110).

## Ports
- **Ruling: 8790 stays the default** (server.rs:66; main.rs:75; spec.md:104, :179).
  - The target is Thien's Mac, where the spec's R10 commands use 8790.
  - The process on this box listening on 0.0.0.0:8790 (smoke.txt line 1, no owner shown) belongs to the box's environment, not to us. It is not a reason to change the product default.
  - `--listen 127.0.0.1:<port>` already is the port knob, and the Builder's smoke used it on 127.0.0.1:18790.
- **Unit 5 must take a port knob** (plan.md unit 5 amended):
  - scripts/done/07-dash.sh reads `DASH_LISTEN` (default `127.0.0.1:8790`) and passes it to `suix dash --listen`. Every R10 curl and lsof command uses that port.
  - Before starting, if anything already listens on the port, the script prints FAIL naming the port and `DASH_LISTEN`, and exits non-zero. It never picks another port silently.
  - On this box the check runs with `DASH_LISTEN=127.0.0.1:18790`.
- Recorded in decisions.tsv.

## Simplify items (removals, no behaviour change)
1. server.rs:157 and :288: `writer: Arc<ControlWriter>` sits inside an `Arc<AppState>`. The inner Arc is never cloned on its own (`git grep -n "writer" b43f368 -- indexer/src/dash/server.rs` finds :157, :288, :483). Make the field `writer: ControlWriter` and initialise it with `ControlWriter::new()`. The call at :483 is unchanged.
2. server.rs:480 and :491: the local `let cap = st.max_streams_cap;` duplicates a field that is still reachable, because `st` is only cloned into `st2` (:481). Delete :480 and pass `st.max_streams_cap` at :491.
3. server.rs:68 and :70: `pub` on TOKEN_HEADER and PRUNE_EVERY_MS is an unused export. Only server.rs uses them; the tests use the literal header (tests/dash_server.rs:334). Drop `pub` from both. Check: `git grep -n "TOKEN_HEADER\|PRUNE_EVERY_MS" b43f368 -- indexer/` finds only server.rs:68, 70, 191, 224.
4. server.rs:464-466 has an impossible guard: `StatusCode::from_u16(code).unwrap_or(INTERNAL_SERVER_ERROR)`, while every caller passes a constant 400/403/409/500 or status_for's result. Have `status_for` (:118-124) return `StatusCode`, and have `error` take a `StatusCode`. That deletes the from_u16 and the fallback.
   - tests/dash_server.rs:922-925 keep compiling unchanged, because http's StatusCode implements `PartialEq<u16>`. This is unverified until the Builder compiles it; if it does not hold, skip this item rather than edit the test.

Kept:
- The duplicate check_listen in main.rs:160 and server.rs:267. main must refuse before load(); start is the library guard that test (a) uses.
- tip_every `.max(1)` at server.rs:290-292 next to main.rs's `tip_every_s.max(1)`. DashConfig is a pub API that tests build directly.

## Spec/plan compliance before VERIFY
A. /api/history can still return 1,441 buckets, and a bucket that starts exactly at the cutoff. Records are kept for t in [now − 24 h, now] (history.rs:323), and buckets are kept for start ≥ cutoff (server.rs:430). When now is an exact multiple of 60,000 ms and a record has sampled_at_ms == now, the starts run from cutoff to now inclusive: 1,441 buckets.
   - Spec says "1,440 points per series" (spec.md:135).
   - Fix (behaviour change, so not a simplify item): `b.start_ms > cutoff` at server.rs:430. Bucket starts are multiples of 60 s, so this is the same as today except when the cutoff falls exactly on a minute.
   - Test (f2): ManualClock at now = k·60,000, records at now − 24 h and at now, assert len == 1,440.
   - Test (f) uses wall_ms() (tests/dash_server.rs:752), which hits this case about once in 60,000 runs, so it cannot catch it.
   - Added to plan.md unit 4 as a follow-up.
B. 8790 conflict on the box: see Ports. Unit 5 now has the knob and the "port busy" FAIL.
C. Plan unit 4 tests (a)-(j) are all present (tests/dash_server.rs:360-974), and dash_server passes 11 of 11.
D. Spec R10 (spec.md:179) uses `lsof -iTCP:8790 -sTCP:LISTEN` to show 127.0.0.1 only. On a host where something else holds 0.0.0.0:<port>, that check would list both listeners. 07-dash.sh must assert that the suix pid owns a 127.0.0.1 listener and that no other listener exists on the port, as written in the unit 5 amendment.

# Intent: Monitoring dashboard for sui-indexer-core
Status: proposed
Author: Thien Cao · Date: 2026-12-29 · Source: idea (Thien, 2026-12-29 20:25 UTC+7; answers 20:28 UTC+7) · Written by: eng-ba
Note: `.engineering/project.yaml` still says `phase: greenfield`, and `docs/intent.md` is the indexer's own intent, so this feature intent lives under `.engineering/work/`.
## Problem
The indexer (`suix live`, `suix backfill`) has no UI: no web, frontend or dashboard file is tracked in the repo. Status comes only from `suix coverage --json` (stored and missing ranges, stored_checkpoints, store_bytes, live_hi, lag_s, fullnode_height, lag_cp_fullnode; indexer/src/coverage.rs:19-40) and from log lines on stderr (indexer/src/main.rs:62-68). Thien wants to see every status value and metric of the system on one screen, updated in realtime.

## Proposed outcome
On Thien's machine, one page shows the live, backfill, storage, process and archive state of the indexer. Every value refreshes every 1 s, history charts cover the last 24 h, and alerts appear on the page. From the same page Thien can pause or resume and set the archive stream count.

## Affected users and systems
Only Thien, on his own machine (his answer, 2026-12-29). Affected systems: the running `suix live` and `suix backfill` processes, the store directory, and `control.toml` (`paused`, `max_streams`; indexer/src/control.rs:20-25), which both processes re-read every 5 s (indexer/src/control.rs:16).

## Scope
- Live: full node tip (fullnode_height), latest stored checkpoint (live_hi), lag in seconds (lag_s) and in checkpoints (lag_cp_fullnode).
- Backfill: progress, stored ranges and missing ranges (ranges, missing; floor, l0).
- Storage: store_bytes against the 50 GB cap (store_max_bytes, indexer/src/config.rs:25-26,48) and free space on the store volume.
- Processes: `suix live` and `suix backfill` running or stopped, and the latest error of each.
- Archive: current stream count, 429 error count, download rate.
- Current control values (`paused`, `max_streams`).
- Alerts on the page when live lags or the disk is nearly full (thresholds in Decisions).
- History charts of the values above over the last 24 h.
- Controls: pause/resume and archive stream count, with the same effect as editing `control.toml` by hand.

## Non-goals
- Public or remote access; access from another machine.
- Multiple users, accounts or authentication.
- Decoded token data or token pages (a later intent, docs/intent.md:24).
- Any change to indexing behavior beyond what `paused` and `max_streams` already do.
- Notifications outside the page (Telegram, email, and so on).
- Starting or stopping the `suix` processes from the page, deleting data, or changing `suix.toml`.

## Acceptance criteria
- [ ] With `suix live` running and the page open, when `live_hi` in `suix coverage --json` changes, the page shows the new value within 2 s (observed on screen, timed against repeated `suix coverage --json` output).
- [ ] At the same moment, the page's tip, live_hi, lag in checkpoints, stored and missing ranges and stored_checkpoints equal `suix coverage --json`; lag_s differs by at most 2 s; store_bytes is equal.
- [ ] Free space on the page matches the free bytes of the store volume (for example `df` on `store_dir`) within 1%.
- [ ] Pause on the page: `control.toml` gets `paused = true` and its other keys keep their values. Within 10 s the backfill log shows `paused=true` (indexer/src/throttle.rs:131-136), and backfill progress stops advancing. Resume sets `paused = false`, and backfill advances again.
- [ ] Stream control on the page: setting N (1 to max_streams_cap) writes `max_streams = N`; within 10 s the log shows `streams=N reason=control` (indexer/src/throttle.rs:150-151). A value above max_streams_cap is not applied above the cap (indexer/src/throttle.rs:138-149).
- [ ] Each alert appears on the page when its threshold is forced and clears when the value is back under it: lag > 60 s (for example stop `suix live` and wait), store ≥ 90% of store_max_bytes, free space < 10 GB.
- [ ] After the page has been open for at least 10 minutes, reloading it still shows the history recorded before the reload, and history older than 24 h is no longer shown.
- [ ] Killing the dashboard process leaves `suix live` and `suix backfill` running, and live_hi keeps advancing.
- [ ] With the dashboard open and refreshing for 10 minutes while `suix live` runs, `suix coverage --json` shows lag_s ≤ 60 at the end (spec R1, docs/spec.md:23).
- [ ] From another host on the same network, the dashboard does not answer.

## Constraints
- Free only: no paid service or provider.
- Runs on Thien's personal machine, next to the indexer.
- Must not slow live ingestion: the lag target of at most 60 s (spec R1) still holds.
- The dashboard being down, crashing or restarting must not stop or change the indexer.
- Stored checkpoints and their format stay untouched.

## Risks
- Controls change a running indexer: a wrong click pauses archive fetching (backfill and live gap fill).
- `paused` gates only archive fetches (indexer/src/throttle.rs:7,207; indexer/src/live.rs:8-11). The live full node stream is not behind the throttle, so live can keep advancing while paused. What "paused" shows and does for live must be clear on the page.
- `control.toml` rejects unknown keys (indexer/src/control.rs:19), and a file that fails to parse keeps the last good values (indexer/src/control.rs:44-45,64-65). A bad write from the page would silently stop later control changes.
- Refresh cost: `suix coverage --json` recounts store bytes from disk (indexer/src/coverage.rs:28-30,140; indexer/src/cap.rs:5-7,49-51) and calls the public full node (indexer/src/coverage.rs:151-159; indexer/src/main.rs:95-96). Doing that every second could load the disk or the full node.
- Binding beyond localhost would expose the controls to the network.
- Risk classes (BA reading, for the Architect to mark): the kit lists new-architecture, migration, security, money and public-api (.engineering/templates/spec.md:24-28). A dashboard is likely a new service or module boundary, so new-architecture likely applies. Controls reachable over a network are a trust boundary, so security may apply if the dashboard is not limited to this machine. Migration, money and public-api do not look touched. A wrong click is an operational risk, not a class of its own. Any marked class means H2 (.engineering/templates/spec.md:21-22).

## Decisions
- Only Thien uses it, on his own machine, with controls for pause/resume and archive streams (Thien, 2026-12-29 20:28).
- Values shown: the six groups in Scope (Thien, 2026-12-29 20:28).
- Realtime means every value refreshes every 1 s, with history charts (Thien, 2026-12-29 20:28).
- BA default, Thien may change at PR review: alerts appear on the page only, with no outside notification.
- BA default, Thien may change at PR review: alert when lag > 60 s (spec R1), when store_bytes ≥ 90% of store_max_bytes, or when free space < 10 GB (live stops below live_min_free_bytes, 5 GB; indexer/src/config.rs:56-57).
- BA default, Thien may change at PR review: history is kept for 24 h.

## Open questions
1. Data source for the page: `suix coverage --json`, the in-memory prometheus registries (created but not served: indexer/src/live.rs:133,177; indexer/src/backfill.rs:86,250; prometheus dependency indexer/Cargo.toml:27), or a new status output. Eng Architect.
2. Where the stream count, 429 count, download rate, latest error and process running/stopped come from. Today the stream count is only in memory and in `streams=` log lines (indexer/src/throttle.rs:51-56), and no 429 counter or download rate exists. Eng Architect.
3. Where the 24 h history is stored, and whether it survives a dashboard restart. Eng Architect.
4. How the controls write `control.toml` safely: keep other keys, never leave a file that fails to parse, and handle a hand edit made at the same time. Eng Architect.
5. How to keep the dashboard reachable only from this machine. Eng Architect.
6. How to refresh every 1 s without the disk recount or full node calls slowing live ingestion. Eng Architect.
7. Stack for the dashboard. Eng Architect.
8. Whether pause should also stop the live full node stream, or only show that live keeps advancing while paused. Thien, if he wants more than today's `paused` behavior.
9. Confirm the three BA defaults (page-only alerts, thresholds, 24 h history). Thien at PR review.

## Done check for Eng Lead
On Thien's machine, with `suix live` and `suix backfill` running, every acceptance criterion above passes, with screen captures and command outputs saved as evidence.

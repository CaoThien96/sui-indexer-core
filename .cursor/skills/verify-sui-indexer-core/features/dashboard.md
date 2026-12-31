# suix dash (monitoring dashboard)

- Reach: `suix dash --config <cfg> [--listen 127.0.0.1:<port>]` (default 127.0.0.1:8790), then open
  `http://127.0.0.1:<port>/` in a browser on the same machine. Needs `suix live` and
  `suix backfill` running on the same store for every panel to fill. Scripted part:
  `scripts/done/07-dash.sh` (R1-R10; `SCRATCH=1` for a fresh store, `DASH_LISTEN` for the port).
- Drive (browser journey, about 15 min, with live and backfill running):
  1. Open the page. Within 2 s the Live panel ticks every second (SSE). Take a screenshot (R1, R11).
  2. Check every panel against `suix coverage --json --config <cfg>` run at the same time:
     Live (tip, live_hi, lag_s, lag in checkpoints; at the tip it reads "at tip (<n>, tip <age> s old)"),
     Backfill (progress N/D, current chunk, ranges, missing, floor, l0), Storage (store_bytes vs
     store_max_bytes and backfill_max_bytes, free = `df -k <store_dir>` Avail within 1 %),
     Processes (running/stopped with the latest error, live and backfill), Archive (streams,
     429 count in the window with its note about counts while the dashboard was down, download
     rate), Control (paused, max_streams, "applied by live/backfill"). Coverage values lie between the
     page values just before and just after the coverage run (bracketing, not equality).
  3. Click Pause. The page says pause stops archive fetches only (live keeps following the tip).
     `diff` of control.toml shows only the `paused` line; within 10 s both logs show
     `paused=true` and the page shows "applied by live/backfill: paused"; backfill N stops.
     Click Resume: N advances again within 120 s.
  4. Set streams to 1, then to max_streams_cap: control.toml has `max_streams = N`, both logs
     `streams=N reason=control`, Archive shows N streams. A value outside 1..=cap is refused and the
     file is unchanged.
  5. Reload the page (Cmd-R): the 24 h charts keep the samples from before the reload.
  6. Kill the dashboard (`kill -9 <dash pid>`): live and backfill keep running (`suix coverage`
     live_hi still advances; `_suix/status-*.json` keep updating). Start it again: the charts
     come back from the history dir (default `~/.suix-dash/history`).
- End state that proves it: `scripts/done/07-dash.sh` ends `PASS 07-dash (10 checks)` with one
  PASS line per R1-R10 in `.engineering/evidence/monitoring-dashboard/07-dash/checks.txt`
  (sub-results in `subchecks.txt`, R2 rounds in `r2-rounds.tsv`), plus the screenshots of steps 1-2.
- Gotchas: anything already listening on the port makes 07-dash.sh FAIL at once (it never picks
  another port); on the Linux box use `DASH_LISTEN=127.0.0.1:18790` (0.0.0.0:8790 there belongs to
  another process). The tip is 1-2 s old by design, so lag in checkpoints can be 0 or negative at
  the tip. R10's other-host check needs a second device: run the curl that 07-dash.sh prints and
  pass its output file as `R10_REMOTE_OUT`. A control.toml that does not parse is never
  overwritten: the page shows 409 "fix control.toml by hand".

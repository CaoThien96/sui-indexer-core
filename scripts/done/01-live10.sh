#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 01-live10.sh: R1 (spec.md:138, plan.md:120). Fresh store, suix live for LIVE_SECS
# (default 600), then suix coverage --json. Pass: exactly 1 range, lag_s <= 60.
# Evidence: .engineering/work/sui-indexer-core/evidence/01-live10/ (EVIDENCE_ROOT overrides the root).
# Smoke: LIVE_SECS < 600.
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

LIVE_SECS=${LIVE_SECS:-600}

main() {
  local store live f
  need_bin "$SUIX"
  store=$WORK/store
  CFG=$WORK/suix.toml
  make_config "$CFG" "$store"
  write_control
  echo "live_secs=$LIVE_SECS" >> "$EV/run-info.txt"
  if ! is_int "$LIVE_SECS" || [ "$LIVE_SECS" -lt 600 ]; then smoke "LIVE_SECS=$LIVE_SECS < 600"; fi
  coverage_json before   # fresh store: no store yet, exit 1 expected
  start_bg "$EV/live.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  wait_for_file "$store/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s (see live.log)"
  log "live running (pid $live); waiting $LIVE_SECS s"
  sleep "$LIVE_SECS"
  check_ok "live still running after $LIVE_SECS s" alive "$live"
  coverage_json after
  stop_pid "$live"
  log "live stopped (SIGTERM), exit $EXIT_RC"
  cp "$store/_suix/state.json" "$EV/state.json"
  f=$EV/coverage-after.json
  check "coverage --json exit code" "$COV_RC" eq 0
  check "exactly 1 range" "$(jget "$f" 'len(d["ranges"])')" eq 1
  check "the range starts at L0" "$(jget "$f" 'd["ranges"][0][0]')" eq "$(jget "$EV/state.json" 'd["l0"]')"
  check "lag_s <= $LAG_MAX_S (lag_s=$(jget "$f" 'd["lag_s"]'))" "$(jget "$f" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")" eq true
}

run_main 01-live10 main

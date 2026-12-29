#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 03-netcut.sh: R6 (spec.md:140, plan.md:122). Test build (--features fault). With live and
# backfill running: cut the network for CUT_SECS (180) and log the times; AFTER_CUT_SECS (300) later
# set fault_429_secs = FAULT_429_SECS (120); wait until suix coverage lag <= 60 s and the stream
# count has recovered, RECOVER_MAX_SECS (900) at most.
# Pass: no manual step (both processes alive throughout), audit gaps 0, the log shows streams
# halving to 1 on the 429s and recovering, live lag back <= 60 s.
# Cut methods (NETCUT): wifi = networksetup -setairportpower <dev> off/on (macOS, sudo);
# pf = pf anchor com.apple/suix-done blocking the two hosts (macOS, sudo; use on Ethernet);
# dry = print the commands, cut nothing (the default on Linux; the run then ends SMOKE, not R6 evidence).
# Evidence: .engineering/work/sui-indexer-core/evidence/03-netcut/ (EVIDENCE_ROOT overrides the root).
# Smoke: NETCUT=dry or DRY_RUN=1 (also the Linux auto fallback).
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

WARMUP_SECS=${WARMUP_SECS:-60}
CUT_SECS=${CUT_SECS:-180}
AFTER_CUT_SECS=${AFTER_CUT_SECS:-300}
FAULT_429_SECS=${FAULT_429_SECS:-120}
RECOVER_MAX_SECS=${RECOVER_MAX_SECS:-900}
FLOOR_TIME=${FLOOR_TIME:-}

MARK="=== done-check marker: fault_429_secs set"

# halved_recovered_in <log>: after the marker (so real archive 429s seen earlier do not count),
# a "streams=1 reason=429" line, and after the last reason=429 line a reason=clean line that
# raised streams to >= 2.
halved_recovered_in() {
  [ -f "$1" ] || return 1
  awk -v mark="$MARK" '
    index($0, mark) == 1 { m = 1; next }
    m && /streams=1 reason=429/ { h = 1 }
    m && /streams=[0-9]+ reason=429/ { l = NR }
    m && /streams=([2-9]|[1-9][0-9]+) reason=clean/ { c = NR }
    END { exit !(h && c > l) }' "$1"
}
halved_and_recovered() {
  local f
  for f in "$EV/backfill.log" "$EV/live.log"; do
    if halved_recovered_in "$f"; then return 0; fi
  done
  return 1
}

main() {
  local store live bf during t429 deadline minimum lagok audit_rc=0
  need_bin "$SUIX_FAULT"
  net_method 0
  if [ "$NET_METHOD" = dry ]; then smoke "NET_METHOD=dry: the network is not cut, not R6 evidence"; fi
  net_prepare
  store=$WORK/store
  CFG=$WORK/suix.toml
  if [ -n "$FLOOR_TIME" ]; then make_config "$CFG" "$store" "floor_time=\"$FLOOR_TIME\""
  else make_config "$CFG" "$store"; fi
  write_control
  echo "cut_secs=$CUT_SECS after_cut_secs=$AFTER_CUT_SECS fault_429_secs=$FAULT_429_SECS recover_max_secs=$RECOVER_MAX_SECS" >> "$EV/run-info.txt"
  start_bg "$EV/live.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  wait_for_file "$store/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s"
  start_bg "$EV/backfill.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  sleep "$WARMUP_SECS"
  coverage_json before

  echo "probe_before=$(probe)" >> "$EV/netcut.txt"
  echo "cut_start=$(now7) method=$NET_METHOD" >> "$EV/netcut.txt"
  net_off
  sleep 5
  during=$(probe)
  echo "probe_during=$during" >> "$EV/netcut.txt"
  log "network cut ($NET_METHOD) for $CUT_SECS s; probe during the cut: $during"
  sleep $(( CUT_SECS > 5 ? CUT_SECS - 5 : 0 ))
  net_on
  echo "cut_end=$(now7)" >> "$EV/netcut.txt"
  sleep 5
  echo "probe_after=$(probe)" >> "$EV/netcut.txt"
  if [ "$NET_METHOD" != dry ]; then
    check "the network was cut (probe during the cut)" "$during" eq unreachable
  fi
  check_ok "live alive after the cut (no manual step)" alive "$live"
  check_ok "backfill alive after the cut (no manual step)" alive "$bf"

  log "waiting $AFTER_CUT_SECS s, then a $FAULT_429_SECS s 429 burst"
  sleep "$AFTER_CUT_SECS"
  echo "$MARK $(now7)" >> "$EV/backfill.log"   # both logs are opened for append
  echo "$MARK $(now7)" >> "$EV/live.log"
  write_control "fault_429_secs = $FAULT_429_SECS"
  t429=$(epoch)
  echo "fault_429_set=$(now7)" >> "$EV/netcut.txt"
  minimum=$(( t429 + FAULT_429_SECS + 10 ))
  deadline=$(( t429 + RECOVER_MAX_SECS ))
  while :; do
    sleep 15
    coverage_json poll
    lagok=$(jget "$EV/coverage-poll.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")
    if [ "$(epoch)" -ge "$minimum" ] && [ "$lagok" = true ] && halved_and_recovered; then break; fi
    if [ "$(epoch)" -ge "$deadline" ]; then log "recovery wait hit RECOVER_MAX_SECS"; break; fi
  done
  echo "recovered_or_timeout=$(now7)" >> "$EV/netcut.txt"
  coverage_json after
  check_ok "live alive through the burst (no manual step)" alive "$live"
  check_ok "backfill alive through the burst (no manual step)" alive "$bf"
  stop_pid "$live"
  log "live stopped (SIGTERM), exit $EXIT_RC"
  stop_pid "$bf"
  log "backfill stopped (SIGTERM), exit $EXIT_RC"
  grep -h 'streams=' "$EV/backfill.log" "$EV/live.log" > "$EV/streams-lines.txt" 2>/dev/null || true
  "$BIN" coverage --audit --json --config "$CFG" > "$EV/audit.json" 2> "$EV/audit.err" || audit_rc=$?

  check_ok "fault build active (log: fault: 429 burst)" grep -q 'fault: 429 burst' "$EV/backfill.log" "$EV/live.log"
  check_ok "log shows streams halving to 1 on the injected 429s and recovering (reason=clean, >= 2)" halved_and_recovered
  check "live lag_s <= $LAG_MAX_S after recovery (lag_s=$(jget "$EV/coverage-after.json" 'd["lag_s"]'))" "$(jget "$EV/coverage-after.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")" eq true
  check "coverage --audit exit code" "$audit_rc" eq 0
  check "audit gaps" "$(jget "$EV/audit.json" 'd["gaps"]')" eq 0
}

run_main 03-netcut main

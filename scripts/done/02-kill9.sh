#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 02-kill9.sh: R5 (spec.md:139, plan.md:121). Test build (--features fault). With live and
# backfill running: KILLS (3) times sleep a random KILL_MIN..KILL_MAX (20..120) s, kill -9 both and
# restart; once more with fault_slow_write_ms = 3000, poll until a *.tmp-* file exists, kill -9,
# record the temps left on disk, restart. Then suix coverage --audit --decode.
# Pass: gaps 0, duplicates 0, temps 0, decode/digest/link failures 0, the recorded temp is gone.
# A rewritten blob may differ in signature bytes (O1); the digest checks cover it.
# Evidence: .engineering/work/sui-indexer-core/evidence/02-kill9/ (EVIDENCE_ROOT overrides the root).
# The last line printed is "PASS ..." or "FAIL ..."; the exit code matches (0 = PASS).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

KILLS=${KILLS:-3}
KILL_MIN=${KILL_MIN:-20}
KILL_MAX=${KILL_MAX:-120}
SLOW_WRITE_MS=${SLOW_WRITE_MS:-3000}
TEMP_TRIES=${TEMP_TRIES:-100}       # kill -9 attempts to land while a temp exists
TEMP_WAIT_SECS=${TEMP_WAIT_SECS:-60} # per attempt: poll this long for a temp
SETTLE_SECS=${SETTLE_SECS:-60}     # run after the last restart before the audit
FLOOR_TIME=${FLOOR_TIME:-}

STORE="" LIVE="" BF=""

start_both() {
  start_bg "$EV/live.log" "$BIN" live --config "$CFG"
  LIVE=$BG_PID
  wait_for_file "$STORE/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s"
  start_bg "$EV/backfill.log" "$BIN" backfill --config "$CFG"
  BF=$BG_PID
}

kill_both() {
  kill -9 "$LIVE" "$BF" 2>/dev/null || true
  kill9 "$LIVE"
  kill9 "$BF"
}

main() {
  local i s bf_state try seen caught left t audit_rc=0 a
  need_bin "$SUIX_FAULT"
  STORE=$WORK/store
  CFG=$WORK/suix.toml
  if [ -n "$FLOOR_TIME" ]; then make_config "$CFG" "$STORE" "floor_time=\"$FLOOR_TIME\""
  else make_config "$CFG" "$STORE"; fi
  write_control
  echo "kills=$KILLS kill_secs=$KILL_MIN..$KILL_MAX slow_write_ms=$SLOW_WRITE_MS" >> "$EV/run-info.txt"
  start_both
  sleep 10
  coverage_json before
  printf 'cycle\ttime_utc7\tslept_s\tlive_pid\tbackfill_pid\tbackfill_before_kill\n' > "$EV/kills.tsv"
  i=1
  while [ "$i" -le "$KILLS" ]; do
    s=$(( KILL_MIN + RANDOM % (KILL_MAX - KILL_MIN + 1) ))
    log "cycle $i: running $s s, then kill -9 live ($LIVE) and backfill ($BF)"
    sleep "$s"
    if alive "$BF"; then bf_state=running; else bf_state=exited; fi
    kill_both
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$i" "$(now7)" "$s" "$LIVE" "$BF" "$bf_state" >> "$EV/kills.tsv"
    start_both
    i=$((i + 1))
  done

  log "temp phase: fault_slow_write_ms = $SLOW_WRITE_MS, then kill -9 while a *.tmp-* file exists"
  write_control "fault_slow_write_ms = $SLOW_WRITE_MS"
  sleep 12   # control.toml is re-read within 10 s
  caught="" try=1
  while [ -z "$caught" ] && [ "$try" -le "$TEMP_TRIES" ]; do
    seen="" t=$(( $(epoch) + TEMP_WAIT_SECS ))
    while [ -z "$seen" ] && [ "$(epoch)" -lt "$t" ]; do
      seen=$(temps_in "$STORE")
      [ -n "$seen" ] || sleep 0.05
    done
    kill_both
    caught=$(temps_in "$STORE")
    printf 'try %s %s: seen=[%s] left_after_kill9=[%s]\n' "$try" "$(now7)" "$(oneline "$seen")" "$(oneline "$caught")" >> "$EV/temp-tries.txt"
    log "temp try $try: seen [$(oneline "$seen")], on disk after kill -9 [$(oneline "$caught")]"
    [ -n "$caught" ] || start_both
    try=$((try + 1))
  done
  printf '%s\n' "$caught" > "$EV/recorded-temp.txt"
  check "a temp file was on disk when kill -9 hit (recorded-temp.txt)" "$([ -n "$caught" ] && echo yes || echo no)" eq yes
  write_control   # slow writes off
  start_both
  log "restarted; running $SETTLE_SECS s"
  sleep "$SETTLE_SECS"
  check_ok "live still running after the restarts" alive "$LIVE"
  stop_pid "$LIVE"
  log "live stopped (SIGTERM), exit $EXIT_RC"
  stop_pid "$BF"
  log "backfill stopped (SIGTERM), exit $EXIT_RC"
  left=""
  while IFS= read -r t; do
    if [ -n "$t" ] && [ -e "$t" ]; then left="$left $t"; fi
  done < "$EV/recorded-temp.txt"
  check "the recorded temp is gone after restart" "${left:-none}" eq none

  coverage_json after
  "$BIN" coverage --audit --decode --config "$CFG" > "$EV/audit-decode.txt" 2> "$EV/audit-decode.err" || audit_rc=$?
  grep 'objects_checked=' "$EV/audit-decode.txt" > "$EV/objects-line.txt" || true
  a=$EV/audit-decode.txt
  log "audit: $(head -n 1 "$a")"
  log "objects: $(cat "$EV/objects-line.txt")"
  check "coverage --audit --decode exit code" "$audit_rc" eq 0
  check "gaps" "$(field "$a" gaps)" eq 0
  check "duplicates" "$(field "$a" duplicates)" eq 0
  check "temps counted" "$(field "$a" temps)" eq 0
  check "decode or digest failures" "$(field "$a" decode_failures)" eq 0
  check "previous-digest link failures" "$(field "$a" link_failures)" eq 0
  check "objects_failed (objects line saved)" "$(field "$EV/objects-line.txt" objects_failed)" eq 0
}

run_main 02-kill9 main

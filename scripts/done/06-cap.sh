#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 06-cap.sh: R7 (spec.md:143, plan.md:73 and 125): the Unit 5 cap check as a script.
# Fresh store. Caps scaled down at the 47/50 ratio: backfill_max_bytes = S + BF_BAND (1.5 GB),
# store_max_bytes = S + LIVE_BAND (3 GB), S = store bytes after a short live warm-up.
#  B backfill runs one or two chunks, exits 0 with "cap reached" (store bytes);
#  C live keeps advancing (live hi grows over LIVE_ADVANCE_SECS = 120 s);
#  D a partial chunk resumes from its watermark: the byte cap is checked only between chunks
#    (spec.md:88), so the partial comes from the free-space watchdog (min_free_bytes = free now -
#    FREE_DROP), then a restart with room logs "resume bf-<lo> ... from=<wm+1>";
#  E suix coverage --audit: no gap inside stored ranges;
#  F live runs on to store_max_bytes and exits 0 with "live stopped: disk";
#  G store_max_bytes raised, live restarted: it refills its gap from the archive; coverage shows
#    one contiguous range from L0 to live hi and lag <= 60 s; no blob was deleted.
# Evidence: .engineering/work/sui-indexer-core/evidence/06-cap/ (EVIDENCE_ROOT overrides the root).
# The last line printed is "PASS ..." or "FAIL ..."; the exit code matches (0 = PASS).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

BF_BAND=${BF_BAND:-1500000000}
LIVE_BAND=${LIVE_BAND:-3000000000}
FREE_DROP=${FREE_DROP:-300000000}
WARMUP_SECS=${WARMUP_SECS:-30}
BACKFILL_MAX_SECS=${BACKFILL_MAX_SECS:-7200}
LIVE_ADVANCE_SECS=${LIVE_ADVANCE_SECS:-120}
PARTIAL_MAX_SECS=${PARTIAL_MAX_SECS:-3600}
RESUME_SECS=${RESUME_SECS:-15}
RESUME_MIN_FREE=${RESUME_MIN_FREE:-1000000000}
LIVE_STOP_MAX_SECS=${LIVE_STOP_MAX_SECS:-14400}
REFILL_MAX_SECS=${REFILL_MAX_SECS:-1800}
FLOOR_TIME=${FLOOR_TIME:-}
HUGE=1000000000000000000   # backfill-only configs in step D (live keeps its own config)

STORE=""

# cfg <name> [key=value ...]: config file <name>.toml in WORK with the store and FLOOR_TIME.
cfg() {
  local name=$1
  shift
  CFG=$WORK/$name.toml
  if [ -n "$FLOOR_TIME" ]; then make_config "$CFG" "$STORE" "floor_time=\"$FLOOR_TIME\"" "$@"
  else make_config "$CFG" "$STORE" "$@"; fi
}

main() {
  local live bf s bfmax smax smax2 rc hi1 hi2 free minfree plo wm from l0 blobs_e blobs_g lagok contig end audit_rc=0
  need_bin "$SUIX"
  STORE=$WORK/store

  # A: L0 and the starting store bytes S
  cfg suix-0
  write_control
  start_bg "$EV/live-0-warmup.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  wait_for_file "$STORE/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s"
  sleep "$WARMUP_SECS"
  stop_pid "$live"
  coverage_json before
  s=$(jget "$EV/coverage-before.json" 'd["store_bytes"]')
  is_int "$s" || die "no store_bytes in coverage-before.json"
  bfmax=$(( s + BF_BAND ))
  smax=$(( s + LIVE_BAND ))
  l0=$(jget "$STORE/_suix/state.json" 'd["l0"]')
  echo "S=$s backfill_max_bytes=$bfmax store_max_bytes=$smax l0=$l0" | tee "$EV/caps.txt"
  cfg suix-cap "backfill_max_bytes=$bfmax" "store_max_bytes=$smax"
  start_bg "$EV/live-1.log" "$BIN" live --config "$CFG"
  live=$BG_PID

  # B: backfill stops at backfill_max_bytes
  start_bg "$EV/backfill-B-cap.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  if wait_exit "$bf" "$BACKFILL_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$bf"; fi
  log "B: backfill exit $rc; chunks done: $(grep -c 'chunk done bf-' "$EV/backfill-B-cap.log" || true)"
  check "B: backfill exit code at the byte cap" "$rc" eq 0
  check_ok "B: log 'cap reached' with stop=store bytes" grep -Eq 'cap reached.*stop=store bytes' "$EV/backfill-B-cap.log"

  # C: live keeps committing past backfill_max_bytes
  coverage_json C1
  hi1=$(jget "$EV/coverage-C1.json" 'd["live_hi"]')
  sleep "$LIVE_ADVANCE_SECS"
  coverage_json C2
  hi2=$(jget "$EV/coverage-C2.json" 'd["live_hi"]')
  check "C: live hi grows over $LIVE_ADVANCE_SECS s after the backfill cap (from $hi1)" "$hi2" gt "$hi1"

  # D: make a partial chunk (free-space watchdog), then resume it from its watermark
  free=$(free_bytes "$STORE")
  minfree=$(( free - FREE_DROP ))
  echo "D: free=$free min_free_bytes=$minfree" | tee -a "$EV/caps.txt"
  cfg suix-free "backfill_max_bytes=$HUGE" "store_max_bytes=$HUGE" "min_free_bytes=$minfree"
  start_bg "$EV/backfill-D-free.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  if wait_exit "$bf" "$PARTIAL_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$bf"; fi
  plo=$(sed -n 's/.*cap reached; bf-\([0-9][0-9]*\) resumes from its watermark.*/\1/p' "$EV/backfill-D-free.log" | tail -n 1)
  check "D: backfill exit code at the free-space line" "$rc" eq 0
  check "D: running chunk cancelled with its watermark committed (cap reached; bf-<lo> resumes)" "$(is_int "$plo" && echo yes || echo no)" eq yes
  wm=$(jget "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" 'd["checkpoint_hi_inclusive"]')
  [ -f "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" ] && cp "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" "$EV/partial-watermark.json"
  cfg suix-resume "backfill_max_bytes=$HUGE" "store_max_bytes=$HUGE" "min_free_bytes=$RESUME_MIN_FREE"
  start_bg "$EV/backfill-D-resume.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  wait_for_log "$EV/backfill-D-resume.log" "resume bf-$plo |chunk done|cap reached|backfill complete" 300 || true
  sleep "$RESUME_SECS"
  stop_pid "$bf"
  from=$(sed -n "s/.*resume bf-$plo .*from=\([0-9][0-9]*\).*/\1/p" "$EV/backfill-D-resume.log" | head -n 1)
  log "D: partial bf-$plo watermark $wm; resume from $from"
  check "D: restart resumes bf-$plo from watermark + 1" "$from" eq "$( is_int "$wm" && echo $(( wm + 1 )) || echo "wm?")"

  # E: no gap inside stored ranges
  "$BIN" coverage --audit --json --config "$CFG" > "$EV/audit.json" 2> "$EV/audit.err" || audit_rc=$?
  check "E: coverage --audit exit code" "$audit_rc" eq 0
  check "E: audit gaps" "$(jget "$EV/audit.json" 'd["gaps"]')" eq 0
  blobs_e=$(blob_count "$STORE")

  # F: live runs on to store_max_bytes and stops cleanly
  log "F: waiting for live to reach store_max_bytes=$smax (at most $LIVE_STOP_MAX_SECS s)"
  if wait_exit "$live" "$LIVE_STOP_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; fi
  check "F: live exit code at store_max_bytes" "$rc" eq 0
  check_ok "F: log 'live stopped: disk'" grep -q 'live stopped: disk' "$EV/live-1.log"
  coverage_json F

  # G: raise the cap; live refills its gap from the archive
  smax2=$(( smax + LIVE_BAND ))
  cfg suix-raised "backfill_max_bytes=$bfmax" "store_max_bytes=$smax2"
  start_bg "$EV/live-2-raised.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  end=$(( $(epoch) + REFILL_MAX_SECS ))
  while :; do
    sleep 15
    coverage_json G
    lagok=$(jget "$EV/coverage-G.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")
    contig=$(jget "$EV/coverage-G.json" "d['live_hi'] is not None and any(r[0] <= $l0 and r[1] >= d['live_hi'] for r in d['ranges'])")
    if [ "$lagok" = true ] && [ "$contig" = true ]; then break; fi
    if [ "$(epoch)" -ge "$end" ] || ! alive "$live"; then break; fi
  done
  coverage_json after
  check_ok "G: live running after the cap was raised" alive "$live"
  stop_pid "$live"
  check "G: one contiguous range from L0 ($l0) to live hi" "$(jget "$EV/coverage-after.json" "d['live_hi'] is not None and any(r[0] <= $l0 and r[1] >= d['live_hi'] for r in d['ranges'])")" eq true
  check "G: lag_s <= $LAG_MAX_S" "$(jget "$EV/coverage-after.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")" eq true
  blobs_g=$(blob_count "$STORE")
  check "nothing deleted: blob count after G >= after E ($blobs_e)" "$blobs_g" ge "$blobs_e"
}

run_main 06-cap main

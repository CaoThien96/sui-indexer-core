#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 06-cap.sh: R7 (spec.md:143, plan.md:73 and 125): the Unit 5 cap check as a script, in phases
# P0 to P5 plus Z exactly as docs/plan.md "Replan u6-cap" > "06 procedure" says. Each phase
# restarts what it needs and computes its caps from the store bytes (or free bytes) at its own
# start, never one band for the whole run; caps.txt gets one line per phase. Fresh store.
#  P0 free on the volume holding SUIX_WORK >= START_MIN_FREE (12 GB), else exit 2; live warm-up;
#     S1 = store bytes, L0.
#  P1 backfill_max_bytes = S1 + BF_BAND (0.2 GB, less than one chunk), store_max_bytes unbounded;
#     live and backfill. B1 backfill exit 0; B2 "cap reached ... stop=store bytes"; B3 exactly one
#     "chunk done bf-"; C1 live hi grows over LIVE_ADVANCE_SECS (120 s); C2 store bytes >
#     backfill_max_bytes; C3 live alive, no "live stopped" in live-1.log. Blob names -> blobs-p1.txt.
#  P2 live from P1 keeps running; backfill with min_free_bytes = free now - FREE_DROP (0.3 GB):
#     D1 backfill exit 0; D2 running chunk cancelled with its watermark committed; D3 a restart
#     with room logs "resume bf-<lo> ... from=<wm+1>"; E1 coverage --audit exit 0; E2 audit gaps 0.
#     Then live is stopped (SIGTERM).
#  P3 live alone, store_max_bytes = S3 + F_BAND (0.2 GB): F1 live exit 0; F2 "live stopped: disk
#     ... stop=store bytes"; F3 store bytes >= store_max_bytes (the overshoot is logged only).
#  P4 live alone, live_min_free_bytes = free now - LIVE_FREE_DROP (0.2 GB): H1 live exit 0;
#     H2 "live stopped: disk ... stop=free bytes".
#  P5 live down LIVE_DOWN_SECS (180 s); store_max_bytes = store bytes + G_BAND (3 GB); live
#     refills from the archive. G0 lag > 60 s before the restart (a real gap); G1 live alive;
#     G2 one contiguous range from L0 to live hi; G3 lag <= 60 s.
#  Z  Z1 no blob present after P1 is missing (nothing deleted); Z2 coverage --audit exit 0;
#     Z3 gaps 0; Z4 duplicates 0.
# About 65-80 min on a Linux box; needs >= 12 GB free. Smoke: LIVE_ADVANCE_SECS < 120 or
# LIVE_DOWN_SECS < 180. Other knobs change only size and time; every check stays the same.
# Evidence: .engineering/work/sui-indexer-core/evidence/06-cap/ (EVIDENCE_ROOT overrides the root).
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

BF_BAND=${BF_BAND:-200000000}
FREE_DROP=${FREE_DROP:-300000000}
F_BAND=${F_BAND:-200000000}
LIVE_FREE_DROP=${LIVE_FREE_DROP:-200000000}
G_BAND=${G_BAND:-3000000000}
LIVE_DOWN_SECS=${LIVE_DOWN_SECS:-180}
LIVE_ADVANCE_SECS=${LIVE_ADVANCE_SECS:-120}
START_MIN_FREE=${START_MIN_FREE:-12000000000}
WARMUP_SECS=${WARMUP_SECS:-30}
BACKFILL_MAX_SECS=${BACKFILL_MAX_SECS:-7200}
PARTIAL_MAX_SECS=${PARTIAL_MAX_SECS:-3600}
LIVE_STOP_MAX_SECS=${LIVE_STOP_MAX_SECS:-2700}
LIVE_FREE_MAX_SECS=${LIVE_FREE_MAX_SECS:-2700}
REFILL_MAX_SECS=${REFILL_MAX_SECS:-1800}
RESUME_SECS=${RESUME_SECS:-15}
RESUME_MIN_FREE=${RESUME_MIN_FREE:-1000000000}
FLOOR_TIME=${FLOOR_TIME:-}
HUGE=1000000000000000000   # "unbounded" byte cap

STORE=""

# cfg <name> [key=value ...]: config file <name>.toml in WORK with the store and FLOOR_TIME.
cfg() {
  local name=$1
  shift
  CFG=$WORK/$name.toml
  if [ -n "$FLOOR_TIME" ]; then make_config "$CFG" "$STORE" "floor_time=\"$FLOOR_TIME\"" "$@"
  else make_config "$CFG" "$STORE" "$@"; fi
}

caps_line() { echo "$* time=$(now7)" | tee -a "$EV/caps.txt"; }

blob_names() { find "$STORE" -maxdepth 1 -name '*.binpb.zst' -type f | sed 's#.*/##' | sort; }

# need_int <value> <what>: a missing number stops the run (exit 2).
need_int() { is_int "$1" || die "no number for $2 (got '$1')"; }

live_running_no_stop() { alive "$1" && ! grep -q 'live stopped' "$2"; }

main() {
  local live bf rc f0 s1 l0 bfmax1 hi1 hi2 sb free minfree plo wm from s3 smax3 f4 lmf g0 smaxG
  local end lagok contig missing audit_rc=0 zaudit_rc=0
  need_bin "$SUIX"
  STORE=$WORK/store
  echo "knobs: BF_BAND=$BF_BAND FREE_DROP=$FREE_DROP F_BAND=$F_BAND LIVE_FREE_DROP=$LIVE_FREE_DROP G_BAND=$G_BAND LIVE_DOWN_SECS=$LIVE_DOWN_SECS LIVE_ADVANCE_SECS=$LIVE_ADVANCE_SECS START_MIN_FREE=$START_MIN_FREE WARMUP_SECS=$WARMUP_SECS FLOOR_TIME=$FLOOR_TIME" >> "$EV/run-info.txt"
  if ! is_int "$LIVE_ADVANCE_SECS" || [ "$LIVE_ADVANCE_SECS" -lt 120 ]; then smoke "LIVE_ADVANCE_SECS=$LIVE_ADVANCE_SECS < 120"; fi
  if ! is_int "$LIVE_DOWN_SECS" || [ "$LIVE_DOWN_SECS" -lt 180 ]; then smoke "LIVE_DOWN_SECS=$LIVE_DOWN_SECS < 180"; fi

  # P0: free space, live warm-up, S1 and L0
  f0=$(free_bytes "$SUIX_WORK")
  if ! is_int "$f0" || [ "$f0" -lt "$START_MIN_FREE" ]; then
    die "06 needs >= 12 GB free on the volume holding SUIX_WORK; has $f0 (START_MIN_FREE=$START_MIN_FREE)"
  fi
  cfg suix-0
  write_control
  start_bg "$EV/live-0-warmup.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  wait_for_file "$STORE/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s"
  sleep "$WARMUP_SECS"
  stop_pid "$live"
  coverage_json before
  s1=$(jget "$EV/coverage-before.json" 'd["store_bytes"]')
  need_int "$s1" "store_bytes in coverage-before.json"
  l0=$(jget "$STORE/_suix/state.json" 'd["l0"]')
  need_int "$l0" "l0 in _suix/state.json"
  caps_line "P0 free=$f0 S1=$s1 l0=$l0"

  # P1 (B, C): backfill stops at backfill_max_bytes; live keeps committing past it
  bfmax1=$(( s1 + BF_BAND ))
  cfg suix-p1 "backfill_max_bytes=$bfmax1" "store_max_bytes=$HUGE"
  caps_line "P1 S1=$s1 backfill_max_bytes=$bfmax1 store_max_bytes=$HUGE"
  start_bg "$EV/live-1.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  start_bg "$EV/backfill-B-cap.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  if wait_exit "$bf" "$BACKFILL_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$bf"; fi
  log "P1: backfill exit $rc; chunks done: $(grep -c 'chunk done bf-' "$EV/backfill-B-cap.log" || true)"
  coverage_json C1
  hi1=$(jget "$EV/coverage-C1.json" 'd["live_hi"]')
  sleep "$LIVE_ADVANCE_SECS"
  coverage_json C2
  hi2=$(jget "$EV/coverage-C2.json" 'd["live_hi"]')
  sb=$(jget "$EV/coverage-C2.json" 'd["store_bytes"]')
  blob_names > "$EV/blobs-p1.txt"
  check "B1: backfill exit code at the byte cap" "$rc" eq 0
  check_ok "B2: backfill log 'cap reached' with stop=store bytes" grep -Eq 'cap reached.*stop=store bytes' "$EV/backfill-B-cap.log"
  check "B3: backfill finished exactly one chunk" "$(grep -c 'chunk done bf-' "$EV/backfill-B-cap.log" || true)" eq 1
  check "C1: live hi grows over $LIVE_ADVANCE_SECS s after the backfill cap (from $hi1)" "$hi2" gt "$hi1"
  check "C2: store bytes > backfill_max_bytes ($bfmax1)" "$sb" gt "$bfmax1"
  check_ok "C3: live still running, no 'live stopped' in live-1.log" live_running_no_stop "$live" "$EV/live-1.log"

  # P2 (D, E): free-space watchdog cancels the running chunk; a restart resumes it
  free=$(free_bytes "$STORE")
  minfree=$(( free - FREE_DROP ))
  cfg suix-p2-free "backfill_max_bytes=$HUGE" "store_max_bytes=$HUGE" "min_free_bytes=$minfree"
  caps_line "P2 free=$free min_free_bytes=$minfree backfill_max_bytes=$HUGE store_max_bytes=$HUGE"
  start_bg "$EV/backfill-D-free.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  if wait_exit "$bf" "$PARTIAL_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$bf"; fi
  plo=$(sed -n 's/.*cap reached; bf-\([0-9][0-9]*\) resumes from its watermark.*/\1/p' "$EV/backfill-D-free.log" | tail -n 1)
  check "D1: backfill exit code at the free-space line" "$rc" eq 0
  check "D2: running chunk cancelled with its watermark committed (cap reached; bf-<lo> resumes)" "$(is_int "$plo" && echo yes || echo no)" eq yes
  wm=$(jget "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" 'd["checkpoint_hi_inclusive"]')
  if [ -f "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" ]; then
    cp "$STORE/_metadata/watermarks/checkpoint_blob@bf-$plo.json" "$EV/partial-watermark.json"
  fi
  cfg suix-p2-resume "backfill_max_bytes=$HUGE" "store_max_bytes=$HUGE" "min_free_bytes=$RESUME_MIN_FREE"
  start_bg "$EV/backfill-D-resume.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  wait_for_log "$EV/backfill-D-resume.log" "resume bf-$plo |chunk done|cap reached|backfill complete" 300 || true
  sleep "$RESUME_SECS"
  stop_pid "$bf"
  from=$(sed -n "s/.*resume bf-$plo .*from=\([0-9][0-9]*\).*/\1/p" "$EV/backfill-D-resume.log" | head -n 1)
  log "P2: partial bf-$plo watermark $wm; resume from $from"
  check "D3: restart resumes bf-$plo from watermark + 1" "$from" eq "$( is_int "$wm" && echo $(( wm + 1 )) || echo "wm?")"
  "$BIN" coverage --audit --json --config "$CFG" > "$EV/audit.json" 2> "$EV/audit.err" || audit_rc=$?
  check "E1: coverage --audit exit code" "$audit_rc" eq 0
  check "E2: audit gaps" "$(jget "$EV/audit.json" 'd["gaps"]')" eq 0
  stop_pid "$live"
  log "P2: live from P1 stopped (SIGTERM), exit $EXIT_RC"

  # P3 (F): live alone stops at store_max_bytes
  coverage_json p3
  s3=$(jget "$EV/coverage-p3.json" 'd["store_bytes"]')
  need_int "$s3" "store_bytes in coverage-p3.json"
  smax3=$(( s3 + F_BAND ))
  cfg suix-p3 "store_max_bytes=$smax3" "backfill_max_bytes=$smax3"
  caps_line "P3 S3=$s3 store_max_bytes=$smax3 backfill_max_bytes=$smax3"
  start_bg "$EV/live-3-store.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  if wait_exit "$live" "$LIVE_STOP_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$live"; fi
  coverage_json F
  sb=$(jget "$EV/coverage-F.json" 'd["store_bytes"]')
  log "P3: live exit $rc; store bytes $sb, overshoot $( is_int "$sb" && echo $(( sb - smax3 )) || echo "?") bytes over store_max_bytes (logged only)"
  check "F1: live exit code at store_max_bytes" "$rc" eq 0
  check_ok "F2: log 'live stopped: disk' with stop=store bytes" grep -Eq 'live stopped: disk.*stop=store bytes' "$EV/live-3-store.log"
  check "F3: store bytes >= store_max_bytes ($smax3)" "$sb" ge "$smax3"

  # P4 (H): live alone stops below live_min_free_bytes
  f4=$(free_bytes "$STORE")
  lmf=$(( f4 - LIVE_FREE_DROP ))
  cfg suix-p4 "store_max_bytes=$HUGE" "backfill_max_bytes=$HUGE" "live_min_free_bytes=$lmf"
  caps_line "P4 free=$f4 live_min_free_bytes=$lmf store_max_bytes=$HUGE backfill_max_bytes=$HUGE"
  start_bg "$EV/live-4-free.log" "$BIN" live --config "$CFG"
  live=$BG_PID
  if wait_exit "$live" "$LIVE_FREE_MAX_SECS"; then rc=$EXIT_RC; else rc=timeout; stop_pid "$live"; fi
  coverage_json H
  check "H1: live exit code below live_min_free_bytes" "$rc" eq 0
  check_ok "H2: log 'live stopped: disk' with stop=free bytes" grep -Eq 'live stopped: disk.*stop=free bytes' "$EV/live-4-free.log"

  # P5 (G): after LIVE_DOWN_SECS down, live with raised caps refills the gap from the archive
  log "P5: live down for $LIVE_DOWN_SECS s"
  sleep "$LIVE_DOWN_SECS"
  coverage_json G0
  check "G0: lag_s > $LAG_MAX_S before the restart (a real gap; lag_s=$(jget "$EV/coverage-G0.json" 'd["lag_s"]'))" "$(jget "$EV/coverage-G0.json" "d['lag_s'] is not None and d['lag_s'] > $LAG_MAX_S")" eq true
  g0=$(jget "$EV/coverage-G0.json" 'd["store_bytes"]')
  need_int "$g0" "store_bytes in coverage-G0.json"
  smaxG=$(( g0 + G_BAND ))
  cfg suix-raised "store_max_bytes=$smaxG" "backfill_max_bytes=$smaxG"
  caps_line "P5 S5=$g0 store_max_bytes=$smaxG backfill_max_bytes=$smaxG"
  start_bg "$EV/live-5-raised.log" "$BIN" live --config "$CFG"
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
  check_ok "G1: live running after the cap was raised" alive "$live"
  stop_pid "$live"
  log "P5: live stopped (SIGTERM), exit $EXIT_RC"
  check "G2: one contiguous range from L0 ($l0) to live hi" "$(jget "$EV/coverage-after.json" "d['live_hi'] is not None and any(r[0] <= $l0 and r[1] >= d['live_hi'] for r in d['ranges'])")" eq true
  check "G3: lag_s <= $LAG_MAX_S (lag_s=$(jget "$EV/coverage-after.json" 'd["lag_s"]'))" "$(jget "$EV/coverage-after.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")" eq true

  # Z: nothing deleted, final audit
  blob_names > "$EV/blobs-end.txt"
  missing=$(comm -23 "$EV/blobs-p1.txt" "$EV/blobs-end.txt" | wc -l | tr -d ' ')
  "$BIN" coverage --audit --json --config "$CFG" > "$EV/audit-final.json" 2> "$EV/audit-final.err" || zaudit_rc=$?
  check "Z1: blobs present after P1 and missing at the end ($(wc -l < "$EV/blobs-p1.txt" | tr -d ' ') after P1)" "$missing" eq 0
  check "Z2: final coverage --audit exit code" "$zaudit_rc" eq 0
  check "Z3: final audit gaps" "$(jget "$EV/audit-final.json" 'd["gaps"]')" eq 0
  check "Z4: final audit duplicates" "$(jget "$EV/audit-final.json" 'len(d["duplicates"])')" eq 0
}

run_main 06-cap main

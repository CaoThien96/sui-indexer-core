#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 04-chunk-compare.sh: R2, R3 (spec.md:141, plan.md:123). Newest finished chunk in
# chunks.tsv (10,000 checkpoints, from the archive); suix verify-chunk --lo --hi (O1 compare).
# Pass: exit 0, compared=10000, mismatched=0, missing=0, equal + sig_only = 10000.
# sig_only > 0 is recorded for the Architect and does not fail. With no finished chunk in
# SUIX_STORE (default $SUIX_WORK/chunk-store) it first runs live once (records L0) and backfill
# until one chunk is finished. 05 reads the same store.
# Smoke only: CHUNK_LO/CHUNK_HI pick another range; ALLOW_SHORT_CHUNK=1 accepts n != 10000 and
# then ends SMOKE.
# Evidence: .engineering/work/sui-indexer-core/evidence/04-chunk-compare/ (EVIDENCE_ROOT overrides the root).
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

SUIX_STORE=${SUIX_STORE:-$SUIX_WORK/chunk-store}
CHUNK_WAIT_MAX_SECS=${CHUNK_WAIT_MAX_SECS:-5400}
ALLOW_SHORT_CHUNK=${ALLOW_SHORT_CHUNK:-0}
FLOOR_TIME=${FLOOR_TIME:-}

make_chunk() {
  local live bf end
  log "no finished chunk in $SUIX_STORE; making one (live once for L0, then backfill)"
  if [ ! -f "$SUIX_STORE/_suix/state.json" ]; then
    start_bg "$EV/live.log" "$BIN" live --config "$CFG"
    live=$BG_PID
    wait_for_file "$SUIX_STORE/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s"
    sleep 5
    stop_pid "$live"
  fi
  start_bg "$EV/backfill.log" "$BIN" backfill --config "$CFG"
  bf=$BG_PID
  end=$(( $(epoch) + CHUNK_WAIT_MAX_SECS ))
  while [ -z "$(newest_chunk "$SUIX_STORE")" ] && alive "$bf" && [ "$(epoch)" -lt "$end" ]; do sleep 10; done
  stop_pid "$bf"
  log "backfill stopped, exit $EXIT_RC; chunks.tsv: $(newest_chunk "$SUIX_STORE")"
}

main() {
  local chunk lo hi n rc=0 v compared equal sig_only mismatched missing
  need_bin "$SUIX"
  CFG=$WORK/suix.toml
  if [ -n "$FLOOR_TIME" ]; then make_config "$CFG" "$SUIX_STORE" "floor_time=\"$FLOOR_TIME\""
  else make_config "$CFG" "$SUIX_STORE"; fi
  write_control
  chunk=$(newest_chunk "$SUIX_STORE")
  if [ -z "$chunk" ] && [ -z "${CHUNK_LO:-}" ]; then make_chunk; chunk=$(newest_chunk "$SUIX_STORE"); fi
  [ -f "$SUIX_STORE/_suix/chunks.tsv" ] && cp "$SUIX_STORE/_suix/chunks.tsv" "$EV/chunks.tsv"
  lo=${CHUNK_LO:-${chunk% *}}
  hi=${CHUNK_HI:-${chunk#* }}
  if ! is_int "$lo" || ! is_int "$hi"; then die "no finished chunk found (chunks.tsv: '$chunk')"; fi
  n=$(( hi - lo + 1 ))
  echo "store=$SUIX_STORE lo=$lo hi=$hi n=$n" >> "$EV/run-info.txt"
  log "verify-chunk over [$lo, $hi] ($n checkpoints)"
  coverage_json before
  "$BIN" verify-chunk --lo "$lo" --hi "$hi" --config "$CFG" > "$EV/verify-chunk.txt" 2> "$EV/verify-chunk.err" || rc=$?
  coverage_json after
  v=$EV/verify-chunk.txt
  log "verify-chunk exit $rc: $(cat "$v")"
  compared=$(field "$v" compared); equal=$(field "$v" equal); sig_only=$(field "$v" sig_only)
  mismatched=$(field "$v" mismatched); missing=$(field "$v" missing)
  if [ "$ALLOW_SHORT_CHUNK" = 1 ]; then
    [ "$n" = 10000 ] || smoke "ALLOW_SHORT_CHUNK=1: $n checkpoints, not the 10,000 of spec.md:141"
  else
    check "chunk size" "$n" eq 10000
  fi
  check "verify-chunk exit code" "$rc" eq 0
  check "compared" "$compared" eq "$n"
  check "mismatched" "$mismatched" eq 0
  check "missing" "$missing" eq 0
  check "equal + sig_only" "$(( ${equal:-0} + ${sig_only:-0} ))" eq "$n"
  if is_int "$sig_only" && [ "$sig_only" -gt 0 ]; then
    note "sig_only=$sig_only: archive signatures not stable over time; tell the Architect (not a failure)"
  fi
}

run_main 04-chunk-compare main

#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 05-offline-read.sh: R3, R4 (spec.md:142, plan.md:124). Network off (same method as 03; on
# Linux an empty network namespace via unshare -rn); suix read --lo --hi over the chunk 04 used
# (>= 10,000 checkpoints). Pass: exit 0, checked=n digest_ok=n link_ok=n-1 (n when the file lo-1
# exists: the first link is then checked too). Saves the objects_checked/unchecked/failed line.
# Smoke only: CHUNK_LO/CHUNK_HI pick another range; ALLOW_SHORT_CHUNK=1 accepts n < 10000 and
# then ends SMOKE; NETCUT=dry or DRY_RUN=1 (also the Linux auto fallback) ends SMOKE.
# Evidence: .engineering/work/sui-indexer-core/evidence/05-offline-read/ (EVIDENCE_ROOT overrides the root).
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

SUIX_STORE=${SUIX_STORE:-$SUIX_WORK/chunk-store}
ALLOW_SHORT_CHUNK=${ALLOW_SHORT_CHUNK:-0}

main() {
  local chunk lo hi n rc=0 during link_want r
  need_bin "$SUIX"
  net_method 1
  if [ "$NET_METHOD" = dry ]; then smoke "NET_METHOD=dry: the network is not cut, not R4 evidence"; fi
  net_prepare
  CFG=$WORK/suix.toml
  make_config "$CFG" "$SUIX_STORE"
  write_control
  chunk=$(newest_chunk "$SUIX_STORE")
  lo=${CHUNK_LO:-${chunk% *}}
  hi=${CHUNK_HI:-${chunk#* }}
  if ! is_int "$lo" || ! is_int "$hi"; then die "no finished chunk in $SUIX_STORE (run 04-chunk-compare.sh first)"; fi
  n=$(( hi - lo + 1 ))
  link_want=$(( n - 1 ))
  if [ -e "$SUIX_STORE/$(( lo - 1 )).binpb.zst" ] || [ -e "$SUIX_STORE/$(( lo - 1 )).binpb" ]; then link_want=$n; fi
  echo "store=$SUIX_STORE lo=$lo hi=$hi n=$n link_ok_expected=$link_want" >> "$EV/run-info.txt"
  coverage_json before

  echo "probe_before=$(probe)" >> "$EV/netcut.txt"
  echo "cut_start=$(now7) method=$NET_METHOD" >> "$EV/netcut.txt"
  net_off
  [ "$NET_METHOD" = dry ] || sleep 5
  during=$(probe)
  echo "probe_during=$during" >> "$EV/netcut.txt"
  log "network off ($NET_METHOD; probe: $during); suix read --lo $lo --hi $hi"
  offline "$BIN" read --lo "$lo" --hi "$hi" --config "$CFG" > "$EV/read.txt" 2> "$EV/read.err" || rc=$?
  net_on
  echo "cut_end=$(now7)" >> "$EV/netcut.txt"
  [ "$NET_METHOD" = dry ] || sleep 5
  coverage_json after
  grep 'objects_checked=' "$EV/read.txt" > "$EV/objects-line.txt" || true
  r=$EV/read.txt
  log "read exit $rc: $(head -n 1 "$r")"
  log "objects: $(cat "$EV/objects-line.txt")"

  if [ "$NET_METHOD" != dry ]; then
    check "network off during the read (probe)" "$during" eq unreachable
  fi
  if [ "$ALLOW_SHORT_CHUNK" = 1 ]; then
    [ "$n" -ge 10000 ] || smoke "ALLOW_SHORT_CHUNK=1: $n checkpoints, under the 10,000 of spec.md:142"
  else
    check "checkpoints in range" "$n" ge 10000
  fi
  check "suix read exit code" "$rc" eq 0
  check "checked" "$(field "$r" checked)" eq "$n"
  check "digest_ok" "$(field "$r" digest_ok)" eq "$n"
  check "link_ok" "$(field "$r" link_ok)" eq "$link_want"
  check_ok "objects line saved (objects-line.txt)" grep -q 'objects_checked=[0-9]* objects_unchecked=[0-9]* objects_failed=[0-9]*' "$EV/objects-line.txt"
}

run_main 05-offline-read main

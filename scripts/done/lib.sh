# shellcheck shell=bash
# shellcheck disable=SC2034  # variables set here are read by the scripts that source this file
# Shared helpers for the done-check runners (docs/plan.md Unit 6). Sourced by 01..06, not run.
# Portable: macOS /bin/bash 3.2 with BSD date/sed/find, and Linux with GNU tools.
# Needs python3 (JSON), curl (network probe) and, for 03/05 on macOS, sudo for networksetup/pfctl.

DONE_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd "$DONE_DIR/../.." && pwd)
SLUG=sui-indexer-core
EVIDENCE_ROOT=${EVIDENCE_ROOT:-$REPO/.engineering/work/$SLUG/evidence}
SUIX_WORK=${SUIX_WORK:-$HOME/suix-done-check}
TARGET=${CARGO_TARGET_DIR:-$REPO/indexer/target}
SUIX=${SUIX:-$TARGET/release/suix}
SUIX_FAULT=${SUIX_FAULT:-$TARGET/fault/release/suix}
if [ -z "${SUIX_BASE_CONFIG:-}" ]; then
  if [ -f "$REPO/config/suix.toml" ]; then SUIX_BASE_CONFIG=$REPO/config/suix.toml
  else SUIX_BASE_CONFIG=$REPO/config/suix.example.toml; fi
fi
OS=$(uname -s)
LAG_MAX_S=60
PROBE_URL=${PROBE_URL:-https://fullnode.mainnet.sui.io:443}

NAME="" EV="" WORK="" CFG="" BIN=""
PIDS="" NET_IS_OFF=0 NET_METHOD="" PF_TOKEN="" SUDO_KEEP_PID=""
CHECK_COUNT=0 CHECK_FAILS=0 FAILED="" NOTES="" SMOKE="" FINISHED=0 START_EPOCH=0
BG_PID="" EXIT_RC="" COV_RC=""

now7() { TZ=Asia/Ho_Chi_Minh date '+%Y-%m-%d %H:%M:%S UTC+7'; }
epoch() { date +%s; }
log() { printf '[%s] %s\n' "$(now7)" "$*"; }
die() { log "error: $*"; exit 2; }
is_int() { case ${1:-x} in '' | *[!0-9]*) return 1 ;; esac; }

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# Free bytes on the volume holding $1 (POSIX df, same on BSD and GNU).
free_bytes() { df -Pk "$1" | awk 'NR == 2 { printf "%.0f\n", $4 * 1024 }'; }

# ---- evidence folder, run wrapper and the final PASS/FAIL line ----

ev_init() { # ev_init <NN-name>
  NAME=$1
  EV=$EVIDENCE_ROOT/$NAME
  if [ -d "$EV" ] && [ -n "$(ls -A "$EV" 2>/dev/null)" ]; then
    mv "$EV" "$EV.prev-$(date +%Y%m%d-%H%M%S)"   # keep, never delete, an older run
  fi
  mkdir -p "$EV"
  WORK=$SUIX_WORK/$NAME-$(date +%Y%m%d-%H%M%S)
  mkdir -p "$WORK"
}

# run_main <NN-name> <function>: runs the function with set -e, tees everything to stdout.txt,
# and always ends with one line: "PASS <name> ..." (exit 0, the only evidence), "FAIL <name> ..."
# (exit 1, or 2 when it stopped early), "SMOKE <name> ..." (exit 3: every check passed but a smoke
# override was set, see smoke()), or exit 130 on INT/TERM.
run_main() {
  local rc
  ev_init "$1"
  set +e
  ( set -e; _main_wrap "$2" ) 2>&1 | tee "$EV/stdout.txt"
  rc=${PIPESTATUS[0]}
  exit "$rc"
}

_main_wrap() {
  trap _on_exit EXIT
  trap 'exit 130' INT TERM
  START_EPOCH=$(epoch)
  {
    echo "name=$NAME"
    echo "start=$(now7)"
    echo "host=$(uname -srm)"
    echo "commit=$(git -C "$REPO" rev-parse HEAD 2>/dev/null || echo unknown)"
    echo "evidence=$EV"
    echo "work=$WORK"
    echo "base_config=$SUIX_BASE_CONFIG"
  } > "$EV/run-info.txt"
  log "start $NAME; evidence in $EV; scratch store under $WORK"
  "$1"
  FINISHED=1
}

_on_exit() {
  local rc=$? line
  set +e
  _cleanup
  {
    echo "end=$(now7)"
    echo "duration_s=$(( $(epoch) - START_EPOCH ))"
  } >> "$EV/run-info.txt"
  if [ "$FINISHED" != 1 ]; then
    [ "$rc" -ne 0 ] || rc=2
    line="FAIL $NAME (stopped early, exit $rc; see stdout.txt)"
  elif [ "$CHECK_COUNT" -eq 0 ]; then
    rc=1; line="FAIL $NAME (no checks ran)"
  elif [ "$CHECK_FAILS" -eq 0 ] && [ -n "$SMOKE" ]; then
    rc=3; line="SMOKE $NAME ($CHECK_COUNT checks passed; not evidence:$SMOKE)"
  elif [ "$CHECK_FAILS" -eq 0 ]; then
    rc=0; line="PASS $NAME ($CHECK_COUNT checks)"
  else
    rc=1; line="FAIL $NAME ($CHECK_FAILS of $CHECK_COUNT checks failed:$FAILED)"
  fi
  case $line in FAIL*) [ -z "$SMOKE" ] || line="$line; smoke:$SMOKE" ;; esac
  [ -z "$NOTES" ] || line="$line; note:$NOTES"
  echo "result=$line" >> "$EV/run-info.txt"
  echo "$line" > "$EV/result.txt"
  echo "$line"
  exit "$rc"
}

_cleanup() {
  local p
  if [ "$NET_IS_OFF" = 1 ]; then
    log "restoring the network (cleanup)"
    net_on || log "network restore FAILED: run the restore command by hand (scripts/done/README.md, 'The network cut')"
  fi
  for p in $PIDS; do
    if alive "$p"; then log "cleanup: stopping pid $p"; stop_pid "$p"; fi
  done
  if [ -n "$SUDO_KEEP_PID" ]; then kill "$SUDO_KEEP_PID" 2>/dev/null; fi
  return 0
}

note() { NOTES="$NOTES $*;"; log "note: $*"; echo "note: $*" >> "$EV/checks.txt"; }

# smoke <why>: a smoke override is set (shorter or dry run). The run then ends "SMOKE ..." with
# exit 3 even when every check passes; a failed check still ends "FAIL ..." with exit 1.
smoke() { SMOKE="$SMOKE $*;"; log "smoke: $*"; echo "smoke: $*" >> "$EV/checks.txt"; }

# check <label> <actual> <op> <expected>; op: eq ne ge le gt lt (ge..lt need integers)
check() {
  local label=$1 a=$2 op=$3 e=$4 ok=0
  case $op in
    eq) [ "$a" = "$e" ] && ok=1 ;;
    ne) [ "$a" != "$e" ] && ok=1 ;;
    ge | le | gt | lt)
      if is_int "$a" && is_int "$e"; then
        case $op in
          ge) [ "$a" -ge "$e" ] && ok=1 ;;
          le) [ "$a" -le "$e" ] && ok=1 ;;
          gt) [ "$a" -gt "$e" ] && ok=1 ;;
          lt) [ "$a" -lt "$e" ] && ok=1 ;;
        esac
      fi ;;
    *) die "check: unknown op $op" ;;
  esac
  _record "$ok" "$label (got '$a', want $op '$e')"
}

# check_ok <label> <command...>: passes when the command exits 0.
check_ok() {
  local label=$1 ok=0
  shift
  if "$@"; then ok=1; fi
  _record "$ok" "$label"
}

_record() {
  CHECK_COUNT=$((CHECK_COUNT + 1))
  if [ "$1" = 1 ]; then
    echo "PASS  $2" | tee -a "$EV/checks.txt"
  else
    CHECK_FAILS=$((CHECK_FAILS + 1))
    FAILED="$FAILED [$2]"
    echo "FAIL  $2" | tee -a "$EV/checks.txt"
  fi
}

# ---- JSON (python3; jq is not on every Mac) ----

# jget <file> <python expression over d>: prints the value (None -> null, bool -> true/false),
# or ERR when the file is not JSON or the expression fails.
jget() {
  python3 - "$1" "$2" <<'PY' 2>/dev/null || echo ERR
import json, sys
d = json.load(open(sys.argv[1]))
v = eval(sys.argv[2], {"d": d, "len": len, "any": any, "all": all})
print("null" if v is None else str(v).lower() if isinstance(v, bool) else v)
PY
}

# ---- config, control file, binary ----

need_bin() {
  [ -x "$1" ] || die "binary $1 not found; build it first (scripts/done/README.md)"
  BIN=$1
  { echo "binary=$BIN"; echo "binary_sha256=$(sha256_of "$BIN")"; } >> "$EV/run-info.txt"
}

# make_config <out> <store_dir> [key=value ...]: base config with store_dir, control_path
# (control.toml next to <out>) and the given keys replaced. Values are TOML (quote strings).
make_config() {
  local out=$1 store=$2 kv pat="store_dir|control_path" dir
  shift 2
  dir=$(dirname "$out")
  for kv in "$@"; do pat="$pat|${kv%%=*}"; done
  grep -Ev "^[[:space:]]*($pat)[[:space:]]*=" "$SUIX_BASE_CONFIG" > "$out" || true
  {
    echo
    echo "# done-check overrides ($(now7))"
    echo "store_dir = \"$store\""
    echo "control_path = \"$dir/control.toml\""
    for kv in "$@"; do echo "${kv%%=*} = ${kv#*=}"; done
  } >> "$out"
  cp "$out" "$EV/config-$(basename "$out")"
}

# write_control [line ...]: rewrites control.toml next to $CFG (re-read by suix within 10 s).
write_control() {
  local f l
  f=$(dirname "$CFG")/control.toml
  { echo "# done-check $NAME, $(now7)"; echo "paused = false"; for l in "$@"; do echo "$l"; done; } > "$f"
  { echo "--- $(now7)"; cat "$f"; } >> "$EV/control-history.txt"
}

# ---- processes (started here, stopped by PID only; never by name) ----

alive() { # zombies count as dead
  kill -0 "$1" 2>/dev/null || return 1
  case $(ps -o stat= -p "$1" 2>/dev/null) in Z*) return 1 ;; esac
  return 0
}

start_bg() { # start_bg <logfile> <cmd...>; sets BG_PID
  local logf=$1
  shift
  echo "=== done-check start $(now7): $*" >> "$logf"
  "$@" >> "$logf" 2>&1 &
  BG_PID=$!
  PIDS="$PIDS $BG_PID"
  log "started pid $BG_PID: $(basename "$1") ${2:-} > $(basename "$logf")"
}

# wait_exit <pid> <secs>: 0 and EXIT_RC when it exited in time; 1 when still running.
wait_exit() {
  local pid=$1 end=$(( $(epoch) + $2 ))
  while alive "$pid"; do
    [ "$(epoch)" -lt "$end" ] || return 1
    sleep 1
  done
  EXIT_RC=0
  wait "$pid" 2>/dev/null || EXIT_RC=$?
  return 0
}

stop_pid() { # SIGTERM (graceful: watermark committed), SIGKILL after 90 s; sets EXIT_RC
  local pid=$1
  if alive "$pid"; then
    kill -TERM "$pid" 2>/dev/null || true
    if ! wait_exit "$pid" 90; then
      log "pid $pid ignored SIGTERM for 90 s; kill -9"
      kill -9 "$pid" 2>/dev/null || true
      wait_exit "$pid" 10 || true
    fi
  else
    EXIT_RC=0
    wait "$pid" 2>/dev/null || EXIT_RC=$?
  fi
}

kill9() {
  kill -9 "$1" 2>/dev/null || true
  wait "$1" 2>/dev/null || true
}

wait_for_file() { # wait_for_file <path> <secs>
  local end=$(( $(epoch) + $2 ))
  while [ ! -e "$1" ]; do
    [ "$(epoch)" -lt "$end" ] || return 1
    sleep 1
  done
}

wait_for_log() { # wait_for_log <file> <ERE> <secs>
  local end=$(( $(epoch) + $3 ))
  until grep -Eq -- "$2" "$1" 2>/dev/null; do
    [ "$(epoch)" -lt "$end" ] || return 1
    sleep 1
  done
}

# ---- suix calls ----

# coverage_json <tag>: suix coverage --json -> coverage-<tag>.json (+ .err); sets COV_RC
coverage_json() {
  COV_RC=0
  "$BIN" coverage --json --config "$CFG" > "$EV/coverage-$1.json" 2> "$EV/coverage-$1.err" || COV_RC=$?
  log "coverage $1: exit $COV_RC, $(jget "$EV/coverage-$1.json" '"ranges=%s missing=%s live_hi=%s lag_s=%s store_bytes=%s" % (d["ranges"], len(d["missing"]), d["live_hi"], d["lag_s"], d["store_bytes"])')"
}

oneline() { printf '%s' "$1" | tr '\n' ' '; }

temps_in() { find "$1" -name '*.tmp-*' -type f 2>/dev/null || true; }

blob_count() { find "$1" -maxdepth 1 -name '*.binpb.zst' -type f 2>/dev/null | wc -l | tr -d ' '; }

# newest_chunk <store>: "lo hi" of the finished chunk with the highest lo in _suix/chunks.tsv.
newest_chunk() {
  [ -f "$1/_suix/chunks.tsv" ] || return 0
  awk -F'\t' '$1 ~ /^[0-9]+$/ && $2 ~ /^[0-9]+$/ { if (!s || $1 + 0 > b + 0) { b = $1; h = $2; s = 1 } } END { if (s) print b, h }' "$1/_suix/chunks.tsv"
}

# field <file> <key>: the digits after " key=" or a line-start "key=" (first match).
field() {
  sed -n -e "s/^$2=\([0-9][0-9]*\).*/\1/p" -e "s/.*[ ,]$2=\([0-9][0-9]*\).*/\1/p" "$1" 2>/dev/null | head -n 1
}

# ---- network cut (03, 05) ----
# NETCUT=auto|wifi|pf|unshare|dry. auto: macOS -> wifi when a Wi-Fi port exists, else pf;
# Linux -> unshare (05 only: the command runs in its own empty network namespace) or dry.
# dry prints the commands and touches nothing. Nothing here ever changes a Linux interface.

wifi_dev() {
  networksetup -listallhardwareports 2>/dev/null |
    awk '/^Hardware Port: (Wi-Fi|AirPort)/ { getline; print $2; exit }'
}

# net_method <allow_unshare 0|1>: sets NET_METHOD
net_method() {
  local m=${NETCUT:-auto}
  if [ "${DRY_RUN:-0}" = 1 ]; then m=dry; fi
  if [ "$m" = auto ]; then
    if [ "$OS" = Darwin ]; then
      if [ -n "$(wifi_dev)" ]; then m=wifi; else m=pf; fi
    elif [ "$1" = 1 ] && command -v unshare >/dev/null 2>&1 && unshare -rn true 2>/dev/null; then
      m=unshare
    else
      m=dry
    fi
  fi
  case $m in
    wifi | pf) [ "$OS" = Darwin ] || die "NETCUT=$m works on macOS only; use NETCUT=dry here" ;;
    unshare) [ "$1" = 1 ] || die "NETCUT=unshare cannot cut a running process; use wifi, pf or dry" ;;
    dry) ;;
    *) die "NETCUT=$m: use auto, wifi, pf, unshare or dry" ;;
  esac
  NET_METHOD=$m
  echo "net_method=$m" >> "$EV/run-info.txt"
  log "network cut method: $m"
}

# Ask for the sudo password once, before anything starts, so the cut and the restore never wait
# on a prompt (the check must run with no manual step).
net_prepare() {
  case $NET_METHOD in
    wifi | pf)
      log "sudo is needed for the network cut ($NET_METHOD); enter your password once if asked"
      sudo -v || die "sudo failed"
      ( while sleep 50; do sudo -n -v 2>/dev/null || exit 0; done ) &
      SUDO_KEEP_PID=$!
      ;;
  esac
}

_run_or_print() {
  if [ "$NET_METHOD" = dry ]; then log "DRY_RUN would run: $*"; else log "run: $*"; "$@"; fi
}

_pf_rules() {
  python3 - archive.mainnet.sui.io fullnode.mainnet.sui.io <<'PY'
import socket, sys
ips = sorted({a[4][0] for h in sys.argv[1:] for a in socket.getaddrinfo(h, 443)})
for ip in ips:
    print("block drop out quick proto { tcp udp } from any to %s" % ip)
PY
}

net_off() {
  local dev
  NET_IS_OFF=1   # first: a cut that fails half way is still restored by _cleanup on exit
  case $NET_METHOD in
    wifi)
      dev=${WIFI_DEV:-$(wifi_dev)}
      _run_or_print sudo -n networksetup -setairportpower "$dev" off ;;
    pf)
      _pf_rules > "$WORK/pf-suix.rules"
      cp "$WORK/pf-suix.rules" "$EV/pf-suix.rules"
      _run_or_print sudo -n pfctl -a com.apple/suix-done -f "$WORK/pf-suix.rules"
      PF_TOKEN=$(sudo -n pfctl -E 2>&1 | sed -n 's/^Token : //p')
      awk '{ print $NF }' "$WORK/pf-suix.rules" | while IFS= read -r ip; do
        sudo -n pfctl -k 0.0.0.0/0 -k "$ip" >/dev/null 2>&1 || true   # drop live connections too
      done ;;
    dry)
      log "DRY_RUN would run (macOS): sudo -n networksetup -setairportpower ${WIFI_DEV:-<wifi-dev>} off; nothing is changed here" ;;
    unshare) ;;
  esac
}

# net_on: non-zero when the restore command failed (NET_IS_OFF then stays 1, so the exit trap
# tries again and logs the failure).
net_on() {
  local dev rc=0
  case $NET_METHOD in
    wifi)
      dev=${WIFI_DEV:-$(wifi_dev)}
      _run_or_print sudo -n networksetup -setairportpower "$dev" on || rc=$? ;;
    pf)
      _run_or_print sudo -n pfctl -a com.apple/suix-done -F all || rc=$?
      if [ -n "$PF_TOKEN" ]; then sudo -n pfctl -X "$PF_TOKEN" >/dev/null 2>&1 || true; fi ;;
    dry)
      log "DRY_RUN would run (macOS): sudo -n networksetup -setairportpower ${WIFI_DEV:-<wifi-dev>} on" ;;
    unshare) ;;
  esac
  [ "$rc" -ne 0 ] || NET_IS_OFF=0
  return "$rc"
}

# offline <cmd...>: runs the command with the network cut (unshare: in its own empty network
# namespace; wifi/pf: the cut must already be on; dry: as is).
offline() {
  if [ "$NET_METHOD" = unshare ]; then unshare -rn "$@"; else "$@"; fi
}

# probe: prints reachable or unreachable for PROBE_URL (curl exits 0 on any HTTP answer).
probe() {
  if offline curl -sS -m 8 -o /dev/null "$PROBE_URL" 2>/dev/null; then echo reachable; else echo unreachable; fi
}

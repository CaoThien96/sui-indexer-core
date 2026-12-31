#!/usr/bin/env bash
# shellcheck disable=SC2329,SC2119  # functions run via run_main; write_control's lines are optional
# 07-dash.sh: monitoring-dashboard Done means R1-R10 (.engineering/work/monitoring-dashboard/spec.md
# "Done means"; plan.md unit 5 'done-dash' with its two amendments: DASH_LISTEN with the busy-port
# FAIL, and the R2 source-time bracketing rule). Starts suix live and suix backfill itself, then
# "suix dash --listen $DASH_LISTEN", and prints one PASS/FAIL line per requirement (its sub-results
# are logged just above it and kept in subchecks.txt).
#  SCRATCH=1  a fresh store under SUIX_WORK, caps SCRATCH_STORE_MAX_BYTES / SCRATCH_BACKFILL_MAX_BYTES.
#  SCRATCH=0  (default) the store of SUIX_CONFIG (default config/suix.toml). Stop your own suix live
#             and suix backfill first: this script starts both, restarts live for R6, stops both at
#             the end (SIGTERM, watermarks committed). Restart them yourself afterwards. Refuses (exit 2,
#             nothing started) while any suix live/backfill runs (pgrep) or the watermarks move in 10 s.
#             control.toml is saved at the start and restored on exit, also on Ctrl-C (removed if it was
#             missing at the start; skipped with a note if edited outside the script). Ctrl-C -> exit 130.
#  DASH_LISTEN (default 127.0.0.1:8790). Anything already listening on its port -> FAIL naming the
#             port and DASH_LISTEN, exit 1, nothing started; another port is never picked.
# Order: R10, R1, R2, R3, R4, R5, (dashboard open DASH_OPEN_SECS) R9, R7, R6, R8.
#  R10 lsof (ss on Linux): the suix pid alone holds 127.0.0.1:<port>; curl to this host's LAN IP
#      fails; "suix dash --listen 0.0.0.0:<port>" exits 2; Host evil.example -> 421; POST without
#      token, with a foreign Origin or text/plain -> 403, control.toml unchanged; no Access-Control-*
#      header. Other host: prints the curl to run on a second device; R10_REMOTE_OUT=<file with its
#      output> is waited for (R10_REMOTE_WAIT_SECS) and must show curl_exit=7 or 28.
#  R1  curl -N /api/events with arrival times next to a 0.2 s loop on the live watermark file:
#      R1_CHANGES (20) changes, each with an event (live_hi >= it) <= 2 s after the change.
#  R2  R2_ROUNDS (10) rounds: A = /api/status, C = suix coverage --json (C_start, C_end), B = the first
#      /api/status with sampled_at_ms >= C_end + 2000 and live.tip_at_ms > C_end, within 10 s (else
#      the round FAILs). A <= C <= B for live_hi, stored_checkpoints, store_bytes, tip; range count of
#      C = A's or B's, each upper end A <= C <= B and lower end B <= C <= A (when A, B, C have the
#      same count); lag_cp = tip - live_hi in A and B; |lag_s(C) - lag_s(nearest of A, B)| <= 2.
#      Missing: in A, B and C exactly the gaps of its own ranges above floor; C.floor = A's or B's.
#      FAIL when more than 2 rounds had a range-count change and so no boundary check (count_changed
#      on the last line).
#      r2-rounds.tsv: C_start, C_end, B.sampled_at_ms, B.tip_at_ms and the values of every round.
#  R3  storage.free_bytes vs df -Pk <store> Avail x 1024 within 1 %, R3_ROUNDS (5) rounds.
#  R4  POST paused=true with the token: diff of control.toml is the paused line only; both logs
#      "paused=true" and both status files control_applied.paused within 10 s; backfill N unchanged
#      over 60 s after a 30 s settle; resume: paused line only, N advances within 120 s.
#  R5  POST max_streams N for N in {1, cap}: file line, "streams=N reason=control" in both logs and
#      archive.streams = N in both status files within 10 s; cap+1 and 0 -> 400, file bytes unchanged;
#      hand edit max_streams = cap+5: "reason=cap" in both logs, streams = cap, the page shows the
#      file value cap+5 and the applied value cap; then the file is set back to cap by hand.
#  R9  after DASH_OPEN_SECS (600) with an SSE client connected (the page's stream): coverage
#      lag_s <= 60, every "tick p99" line <= 100 ms, average ps %cpu of suix dash <= 5 (one sample
#      per 5 s), no fsync call in indexer/src/status.rs.
#  R7  page reload: /api/history >= DASH_OPEN_SECS of 60 s buckets, none older than 24 h; dashboard
#      restart after seeding a segment with a sample 25 h old: same, and that segment file is gone.
#  R6  restart with --alert-store-pct 0.99 x current %: store alert fires; --alert-free-bytes free +
#      1 GB: free alert fires; defaults: both clear. SIGTERM live: lag alert fires within 70 s;
#      live restarted: it clears once lag_s <= 60 (LAG_CLEAR_MAX_SECS).
#  R8  kill -9 the dashboard: live_hi advances across two coverage runs R8_GAP_SECS (30) apart, both
#      status files keep updating, live and backfill still running.
# Not done here (by hand on the Mac, see .cursor/skills/verify-sui-indexer-core/features/dashboard.md):
# R1 screen capture, the browser journey, the other-host curl when R10_REMOTE_OUT is not given.
# Smoke (exit 3): SMOKE=1 (DASH_OPEN_SECS defaults to 120; no other-host output needed),
# DASH_OPEN_SECS < 600, R1_CHANGES < 20, R2_ROUNDS < 10, R3_ROUNDS < 5.
# Evidence: .engineering/evidence/monitoring-dashboard/07-dash/ (gitignored; EVIDENCE_ROOT overrides).
# The last line printed is "PASS ..." (exit 0, the only evidence), "FAIL ..." (exit 1 or 2) or
# "SMOKE ..." (exit 3: a smoke override was set).
set -euo pipefail
SMOKE_RUN=${SMOKE:-0}   # read before lib.sh, which reuses SMOKE for the smoke reasons
SCRATCH=${SCRATCH:-0}
EVIDENCE_ROOT=${EVIDENCE_ROOT:-$(cd "$(dirname "$0")/../.." && pwd)/.engineering/evidence/monitoring-dashboard}
# shellcheck source-path=SCRIPTDIR
# shellcheck source=lib.sh
. "$(cd "$(dirname "$0")" && pwd)/lib.sh"

DASH_LISTEN=${DASH_LISTEN:-127.0.0.1:8790}
DASH_PORT=${DASH_LISTEN##*:}
if [ "$SMOKE_RUN" = 1 ]; then DASH_OPEN_SECS=${DASH_OPEN_SECS:-120}; else DASH_OPEN_SECS=${DASH_OPEN_SECS:-600}; fi
R1_CHANGES=${R1_CHANGES:-20}
R1_MAX_SECS=${R1_MAX_SECS:-180}
R2_ROUNDS=${R2_ROUNDS:-10}
R3_ROUNDS=${R3_ROUNDS:-5}
LAG_FIRE_SECS=${LAG_FIRE_SECS:-70}
LAG_CLEAR_MAX_SECS=${LAG_CLEAR_MAX_SECS:-900}
R8_GAP_SECS=${R8_GAP_SECS:-30}
R10_REMOTE_OUT=${R10_REMOTE_OUT:-}
R10_REMOTE_WAIT_SECS=${R10_REMOTE_WAIT_SECS:-600}
SCRATCH_STORE_MAX_BYTES=${SCRATCH_STORE_MAX_BYTES:-6000000000}
SCRATCH_BACKFILL_MAX_BYTES=${SCRATCH_BACKFILL_MAX_BYTES:-4000000000}
FLOOR_TIME=${FLOOR_TIME:-}
WARMUP_SECS=${WARMUP_SECS:-30}
SUIX_CONFIG=${SUIX_CONFIG:-$REPO/config/suix.toml}

BASE=http://$DASH_LISTEN
STORE="" CTRL="" HIST="" LIVE_LOG="" BF_LOG="" LIVE_PID="" BF_PID="" DASH_PID="" DASH_LOG=""
TOKEN="" DASH_T0=0 CPU_PID="" SSE_PID="" D1_LOG=""
R_ID="" R_OK=1 R_BAD=""
CTRL_SAVED="" CTRL_DONE=0

hcurl() { curl --noproxy '*' "$@"; }
yes_if() { if "$@"; then echo yes; else echo no; fi; }
kv() { printf '%s\n' "$1" | tr ' ' '\n' | sed -n "s/^$2=//p" | head -n 1; }
py_le() { python3 -c 'import sys; print("true" if float(sys.argv[1]) <= float(sys.argv[2]) else "false")' "$1" "$2" 2>/dev/null || echo false; }
within_pct() { python3 -c 'import sys; a, b, p = map(float, sys.argv[1:4]); print("true" if abs(a - b) <= b * p / 100 else "false")' "$1" "$2" "$3" 2>/dev/null || echo false; }
log_lines() { wc -l < "$1" | tr -d ' '; }
new_has() { tail -n +"$(( $2 + 1 ))" "$1" 2>/dev/null | grep -Eq -- "$3"; } # new_has <file> <from_line> <ERE>

wait_until() { # wait_until <secs> <cmd...>: polls every second until the command passes
  local end=$(( $(epoch) + $1 ))
  shift
  until "$@"; do
    [ "$(epoch)" -lt "$end" ] || return 1
    sleep 1
  done
}

cmp_ok() { # cmp_ok <actual> <op> <expected>; ops as check() in lib.sh
  case $2 in
    eq) [ "$1" = "$3" ] ;;
    ne) [ "$1" != "$3" ] ;;
    ge | le | gt | lt)
      is_int "$1" && is_int "$3" || return 1
      case $2 in
        ge) [ "$1" -ge "$3" ] ;;
        le) [ "$1" -le "$3" ] ;;
        gt) [ "$1" -gt "$3" ] ;;
        lt) [ "$1" -lt "$3" ] ;;
      esac ;;
    *) return 1 ;;
  esac
}

# One PASS/FAIL line per requirement: r_begin, r_sub for each sub-result, r_end records it.
r_begin() { R_ID=$1; R_OK=1; R_BAD=""; log "---- $1: $2"; }
r_sub() { # r_sub <label> <actual> <op> <expected>
  local line="$R_ID $1 (got '$2', want $3 '$4')"
  if cmp_ok "$2" "$3" "$4"; then line="ok    $line"; else line="FAIL  $line"; R_OK=0; R_BAD="$R_BAD [$1]"; fi
  log "$line"
  echo "$line" >> "$EV/subchecks.txt"
}
r_end() { check_ok "$R_ID: $1${R_BAD:+ (failed:$R_BAD)}" [ "$R_OK" = 1 ]; }

# ---- ports ----

# listeners <port>: "pid address" per TCP listener on the port (pid "?" when the OS does not say).
listeners() {
  if command -v lsof >/dev/null 2>&1; then
    lsof -nP -iTCP:"$1" -sTCP:LISTEN 2>/dev/null | awk 'NR > 1 { print $2, $9 }'
  else
    ss -Hltnp "sport = :$1" 2>/dev/null |
      awk '{ p = "?"; if (match($0, /pid=[0-9]+/)) p = substr($0, RSTART + 4, RLENGTH - 4); print p, $4 }'
  fi
}

# port_busy <port>: 0 when a listener is seen or a connect to 127.0.0.1:<port> is not refused.
port_busy() {
  local rc=0
  [ -z "$(listeners "$1")" ] || return 0
  hcurl -s -o /dev/null -m 3 "http://127.0.0.1:$1/" 2>/dev/null || rc=$?
  [ "$rc" != 7 ]
}

lan_ip() {
  if [ "$OS" = Darwin ]; then ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || true
  else hostname -I 2>/dev/null | awk '{ print $1 }'; fi
}

# ---- dashboard HTTP ----

http_get() { hcurl -sS -m 5 -o "$2" -w '%{http_code}' "$BASE$1" 2>/dev/null || true; } # prints the code
status_ok() { [ "$(http_get /api/status "$WORK/status-probe.json")" = 200 ]; }
sval() { http_get /api/status "$WORK/status-now.json" >/dev/null; jget "$WORK/status-now.json" "$1"; }
alert_is() { [ "$(sval "[a['firing'] for a in d['alerts'] if a['id'] == '$1'][0]")" = "$2" ]; }
lag_cleared() { alert_is lag false && [ "$(sval "d['live']['lag_s'] is not None and d['live']['lag_s'] <= $LAG_MAX_S")" = true ]; }

post_control() { # post_control <tag> <json>: POST as the page does; prints the code, body in post-<tag>.json
  hcurl -sS -m 10 -o "$EV/post-$1.json" -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
    -H "x-suix-dash-token: $TOKEN" -H "Origin: $BASE" --data "$2" "$BASE/api/control" 2>/dev/null || true
  ctrl_mark
}

dash_start() { # dash_start <tag> [suix dash flags...]: waits for a sample, reads the page token
  local tag=$1
  shift
  DASH_LOG=$EV/dash-$tag.log
  start_bg "$DASH_LOG" "$BIN" dash --config "$CFG" --listen "$DASH_LISTEN" --history-dir "$HIST" "$@"
  DASH_PID=$BG_PID
  wait_until 60 status_ok || return 1
  http_get / "$EV/page-$tag.html" >/dev/null
  TOKEN=$(sed -n 's/.*name="suix-dash-token" content="\([0-9a-f]*\)".*/\1/p' "$EV/page-$tag.html" | head -n 1)
  log "dash $tag up (pid $DASH_PID) $*"
}

dash_stop() { stop_pid "$DASH_PID"; log "dash stopped (pid $DASH_PID, SIGTERM), exit $EXIT_RC"; }

# ---- store files ----

status_file() { echo "$STORE/_suix/status-$1.json"; }
file_streams_is() { [ "$(jget "$(status_file "$1")" 'd["archive"]["streams"]')" = "$2" ]; }
applied_paused_is() { [ "$(jget "$(status_file "$1")" 'd["control_applied"]["paused"]')" = "$2" ]; }
bf_n() { sval 'd["backfill"]["progress"]["counted"]["n"]'; }
bf_n_gt() { local n; n=$(bf_n); is_int "$n" && [ "$n" -gt "$1" ]; }

# diff_only_key <diff file> <key>: true when the diff changes exactly one line, the key's line.
diff_only_key() { # the key's line changed, or was added to a missing (empty) control.toml; nothing else
  if [ "$(grep -c '^[<>]' "$1")" = 2 ] && [ "$(grep -Ec "^[<>][[:space:]]*$2[[:space:]]*=" "$1")" = 2 ]; then
    echo true
  elif [ "$(grep -c '^[<>]' "$1")" = 1 ] && [ "$(grep -Ec "^>[[:space:]]*$2[[:space:]]*=" "$1")" = 1 ]; then
    echo true
  else echo false; fi
}

set_key_by_hand() { # set_key_by_hand <key> <int>: rewrites the key's line in place, as an editor save does
  sed -E "s/^([[:space:]]*$1[[:space:]]*=[[:space:]]*)[0-9]+/\1$2/" "$CTRL" > "$WORK/control.hand"
  cat "$WORK/control.hand" > "$CTRL"
  ctrl_mark
  { echo "--- $(now7) by hand: $1 = $2"; cat "$CTRL"; } >> "$EV/control-history.txt"
}

conf_path() { # conf_path <key> <default>: the key's path in $CFG (~ expanded, relative to the config's folder)
  local v
  v=$(sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$CFG" | tail -n 1)
  [ -n "$v" ] || v=$2
  case $v in
    "~"/*) v=$HOME/${v#"~/"} ;;
    /*) ;;
    *) v=$(cd "$(dirname "$CFG")" && pwd)/$v ;;
  esac
  echo "$v"
}

cpu_sampler() { # cpu_sampler <pid> <file>: one ps %cpu sample per 5 s while the pid lives
  while alive "$1"; do
    ps -o %cpu= -p "$1" 2>/dev/null | tr -d ' ' >> "$2" || true
    sleep 5
  done
}

seed_old_segment() { # a copy of the newest history line, 25 h old, in its own hourly segment; prints the path
  python3 - "$HIST" <<'PY' || true
import glob, json, os, sys, time
segs = sorted(glob.glob(os.path.join(sys.argv[1], "*.jsonl")))
lines = [l for l in open(segs[-1]).read().splitlines() if l.strip()] if segs else []
if not lines:
    sys.exit(0)
t = int(time.time() * 1000) - 25 * 3600 * 1000
def put(v):
    if isinstance(v, dict):
        return {k: (t if k == "sampled_at_ms" else put(x)) for k, x in v.items()}
    if isinstance(v, list):
        return [put(x) for x in v]
    return v
path = os.path.join(sys.argv[1], time.strftime("%Y%m%d-%H", time.gmtime(t / 1000)) + ".jsonl")
with open(path, "a") as f:
    f.write(json.dumps(put(json.loads(lines[-1]))) + "\n")
print(path)
PY
}

# ---- guards for SCRATCH=0 (F1) and control.toml restore (F2) ----

# suix_running: "pid args" per running suix live/backfill other than this script (found by name, never killed).
suix_running() {
  local self=${BASHPID:-$} p
  pgrep -fl 'suix( .*)? (live|backfill)( |$)' 2>/dev/null | while read -r p _; do
    if [ "$p" = "$" ] || [ "$p" = "$self" ]; then continue; fi
    printf '%s %s\n' "$p" "$(ps -o args= -p "$p" 2>/dev/null || true)"
  done || true
}

wm_mtimes() { # "<file> <mtime ns>" for the live and backfill watermark files of $STORE
  python3 - "$STORE/_metadata/watermarks" <<'PY' || true
import glob, os, sys
d = sys.argv[1]
for f in sorted([os.path.join(d, "checkpoint_blob.json")] + glob.glob(os.path.join(d, "checkpoint_blob@bf-*.json"))):
    try:
        print(f, os.stat(f).st_mtime_ns)
    except OSError:
        pass
PY
}

ctrl_sha() { if [ -e "$CTRL" ]; then sha256_of "$CTRL"; else echo missing; fi; }
ctrl_mark() { [ -z "$CTRL_SAVED" ] || ctrl_sha > "$WORK/control.last"; } # after every write by this script or its POSTs
ctrl_copy() { if [ -e "$CTRL" ]; then cat "$CTRL" > "$1"; else : > "$1"; fi; } # missing = empty, as the dash reads it

ctrl_save() { # control.toml bytes at the start -> $WORK/control.orig (or "missing")
  if [ -e "$CTRL" ]; then cat "$CTRL" > "$WORK/control.orig"; CTRL_SAVED=present; else CTRL_SAVED=missing; fi
  ctrl_mark
  log "control.toml saved at start ($CTRL_SAVED): $CTRL"
}

# restore_control: puts the start bytes back with cat (keeps a symlink and the permissions), or removes
# the file when it was missing at the start; skips with a note when it changed outside this script.
restore_control() {
  local msg
  [ -n "$CTRL_SAVED" ] && [ "$CTRL_DONE" = 0 ] || return 0
  CTRL_DONE=1
  if [ "$(ctrl_sha)" != "$(cat "$WORK/control.last" 2>/dev/null)" ]; then
    msg=""
  elif [ "$CTRL_SAVED" = present ]; then
    cat "$WORK/control.orig" > "$CTRL"
    msg="control.toml restored"
  elif [ ! -e "$CTRL" ] && [ ! -L "$CTRL" ]; then
    msg="control.toml restored (missing at start and now)"
  elif [ -L "$CTRL" ]; then
    msg=""
  else
    rm -f "$CTRL"
    msg="control.toml restored (missing at start: removed)"
  fi
  if [ -n "$msg" ]; then
    echo "$msg: $CTRL" >> "$EV/subchecks.txt"
    log "$msg: $CTRL"
  else
    echo "control.toml NOT restored: $CTRL changed outside this script during the run (start bytes in $WORK/control.orig)" >> "$EV/subchecks.txt"
    note "control.toml not restored: $CTRL changed outside this script (start bytes in $WORK/control.orig)"
  fi
}

# exit_out (EXIT trap): SIGPIPE is ignored first, so a log line that cannot be written means run_main's tee
# is gone (Ctrl-C reaches the whole process group). The rest (restore note, cleanup, result line) then
# goes to fd 3, this script's own stdout saved before run_main, and the exit code stays 130.
exit_out() { log "exit trap: restore control.toml if still due, cleanup" 2>/dev/null || exec >&3 2>&3; }

# ---- requirements ----

r10() {
  local l ip rc sha code hdr remote p
  r_begin R10 "loopback only, no answer to other hosts, foreign control requests refused"
  l=$(listeners "$DASH_PORT" | tr '\n' ';')
  echo "$l" > "$EV/r10-listeners.txt"
  r_sub "listeners on port $DASH_PORT (pid address)" "$l" eq "$DASH_PID 127.0.0.1:$DASH_PORT;"
  ip=$(lan_ip)
  if [ -n "$ip" ]; then
    rc=0
    hcurl -sS -m 5 -o /dev/null "http://$ip:$DASH_PORT/" > "$EV/r10-lan-ip.txt" 2>&1 || rc=$?
    r_sub "curl http://$ip:$DASH_PORT/ from this host gets no answer (curl exit)" "$rc" ne 0
  else
    r_sub "this host has a LAN IP to probe" none ne none
  fi
  start_bg "$EV/r10-listen-any.log" "$BIN" dash --config "$CFG" --listen "0.0.0.0:$DASH_PORT" --history-dir "$WORK/history-r10"
  if wait_exit "$BG_PID" 20; then rc=$EXIT_RC; else rc=still-running; stop_pid "$BG_PID"; fi
  r_sub "suix dash --listen 0.0.0.0:$DASH_PORT exit code" "$rc" eq 2
  code=$(hcurl -sS -m 5 -o "$EV/r10-host.txt" -w '%{http_code}' -H 'Host: evil.example' "$BASE/api/status" 2>/dev/null || true)
  r_sub "GET /api/status with Host: evil.example" "$code" eq 421
  sha=$(ctrl_sha)
  code=$(hcurl -sS -m 5 -o "$EV/r10-no-token.txt" -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
    -H "Origin: $BASE" --data '{"paused":true}' "$BASE/api/control" 2>/dev/null || true)
  r_sub "POST without token" "$code" eq 403
  code=$(hcurl -sS -m 5 -o "$EV/r10-evil-origin.txt" -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
    -H "x-suix-dash-token: $TOKEN" -H 'Origin: http://evil.example' --data '{"paused":true}' "$BASE/api/control" 2>/dev/null || true)
  r_sub "POST with token and Origin http://evil.example" "$code" eq 403
  code=$(hcurl -sS -m 5 -o "$EV/r10-text-plain.txt" -w '%{http_code}' -X POST -H 'Content-Type: text/plain' \
    -H "x-suix-dash-token: $TOKEN" -H "Origin: $BASE" --data '{"paused":true}' "$BASE/api/control" 2>/dev/null || true)
  r_sub "POST with token as text/plain" "$code" eq 403
  r_sub "control.toml unchanged by the refused POSTs" "$(ctrl_sha)" eq "$sha"
  hdr=$EV/r10-headers.txt
  : > "$hdr"
  for p in / /api/status /api/history; do hcurl -sS -m 5 -D - -o /dev/null "$BASE$p" >> "$hdr" 2>/dev/null || true; done
  hcurl -sS -m 5 -D - -o /dev/null -X POST -H 'Content-Type: application/json' -H 'Origin: http://evil.example' \
    --data '{}' "$BASE/api/control" >> "$hdr" 2>/dev/null || true
  r_sub "Access-Control-* headers on any answer" "$(grep -ci '^access-control-' "$hdr" || true)" eq 0
  echo "curl -m 5 http://${ip:-<this-host-ip>}:$DASH_PORT/; echo curl_exit=\$?" > "$EV/r10-other-host-command.txt"
  log "R10 other host: on a second device on the same LAN, while this runs: $(cat "$EV/r10-other-host-command.txt")"
  if [ -n "$R10_REMOTE_OUT" ]; then
    log "waiting up to $R10_REMOTE_WAIT_SECS s for $R10_REMOTE_OUT"
    wait_for_file "$R10_REMOTE_OUT" "$R10_REMOTE_WAIT_SECS" || true
    remote=""
    if [ -f "$R10_REMOTE_OUT" ]; then
      cp "$R10_REMOTE_OUT" "$EV/r10-other-host-output.txt"
      remote=$(sed -n 's/.*curl_exit=\([0-9][0-9]*\).*/\1/p' "$R10_REMOTE_OUT" | tail -n 1)
    fi
    case $remote in 7 | 28) rc=no-answer ;; *) rc="curl_exit=${remote:-none}" ;; esac
    r_sub "other host: no answer (curl_exit 7 or 28 in R10_REMOTE_OUT)" "$rc" eq no-answer
  elif [ "$SMOKE_RUN" = 1 ]; then
    log "R10 other-host output not given (R10_REMOTE_OUT unset); allowed with SMOKE=1"
  else
    r_sub "other-host curl output given (R10_REMOTE_OUT)" unset eq given
  fi
  r_end "loopback only; foreign Host 421; foreign control requests 403"
}

r1() {
  local out
  r_begin R1 "SSE event arrival - live watermark change <= 2 s for $R1_CHANGES changes"
  out=$(python3 - "$BASE/api/events" "$STORE/_metadata/watermarks/checkpoint_blob.json" "$R1_CHANGES" "$R1_MAX_SECS" "$EV" <<'PY' || true
import json, subprocess, sys, threading, time
url, wm, n, limit, ev = sys.argv[1], sys.argv[2], int(sys.argv[3]), float(sys.argv[4]), sys.argv[5]
ms = lambda: int(time.time() * 1000)
events = []
p = subprocess.Popen(["curl", "--noproxy", "*", "-sN", "-m", str(int(limit) + 30), url],
                     stdout=subprocess.PIPE, universal_newlines=True, bufsize=1)
def reader():
    for line in p.stdout:
        t = ms()
        if line.startswith("data:"):
            try:
                events.append((t, json.loads(line[5:].strip())["live"]["live_hi"]))
            except Exception:
                pass
threading.Thread(target=reader, daemon=True).start()
def read_wm():
    try:
        return json.load(open(wm)).get("checkpoint_hi_inclusive")
    except Exception:
        return None
changes, last, end = [], read_wm(), time.time() + limit
while len(changes) < n and time.time() < end:
    time.sleep(0.2)
    v = read_wm()
    if v is not None and v != last:
        changes.append((ms(), v))
        last = v
time.sleep(3)
p.terminate()
ok, worst = 0, None
with open(ev + "/r1-changes.tsv", "w") as f:
    f.write("change_ms\tlive_hi\tevent_ms\tdelta_ms\n")
    for tc, v in changes:
        te = next((t for t, h in events if h is not None and h >= v), None)
        d = None if te is None else te - tc
        if d is not None and d <= 2000:
            ok += 1
        worst = d if worst is None or (d is not None and d > worst) else worst
        f.write("%d\t%d\t%s\t%s\n" % (tc, v, te, d))
with open(ev + "/r1-events.tsv", "w") as f:
    f.write("arrival_ms\tlive_hi\n")
    for t, h in events:
        f.write("%d\t%s\n" % (t, h))
print("changes=%d ok=%d events=%d worst_delta_ms=%s" % (len(changes), ok, len(events), worst))
PY
)
  log "R1: ${out:-python error}"
  r_sub "live watermark changes seen" "$(kv "$out" changes)" ge "$R1_CHANGES"
  r_sub "changes with an event <= 2 s after them" "$(kv "$out" ok)" eq "$(kv "$out" changes)"
  log "R1 screen capture of the page during the run: by hand (features/dashboard.md)"
  r_end "SSE arrival within 2 s of $R1_CHANGES live_hi changes (worst $(kv "$out" worst_delta_ms) ms)"
}

r2() {
  local out last
  r_begin R2 "source-time bracketing against suix coverage --json, $R2_ROUNDS rounds"
  out=$(python3 - "$BASE" "$BIN" "$CFG" "$R2_ROUNDS" "$EV" <<'PY' || true
import json, subprocess, sys, time, urllib.request
base, binp, cfg, rounds, ev = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), sys.argv[5]
ms = lambda: int(time.time() * 1000)
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
def status():
    with opener.open(base + "/api/status", timeout=5) as r:
        return json.load(r)
def dash(x):
    return {"live_hi": x["live"]["live_hi"], "stored_checkpoints": x["coverage"]["stored_checkpoints"],
            "store_bytes": x["storage"]["store_bytes"], "tip": x["live"]["tip"],
            "ranges": x["coverage"]["ranges"], "missing": x["coverage"]["missing"],
            "floor": x["coverage"]["floor"], "lag_s": x["live"]["lag_s"], "lag_cp": x["live"]["lag_cp"],
            "at": x["sampled_at_ms"], "tip_at": x["live"]["tip_at_ms"]}
def cov(x):
    return {"live_hi": x["live_hi"], "stored_checkpoints": x["stored_checkpoints"], "store_bytes": x["store_bytes"],
            "tip": x["fullnode_height"], "ranges": x["ranges"], "missing": x["missing"],
            "floor": x["floor"], "lag_s": x["lag_s"]}
def gaps(ranges, floor):  # coverage::missing_ranges(stored, floor or lowest stored, top hi); [] with no ranges
    if not ranges:
        return []
    lo, hi = (floor if floor is not None else ranges[0][0]), ranges[-1][1]
    out, nxt = [], lo
    for a, b in ranges:
        if b < nxt:
            continue
        if a > hi:
            break
        if a > nxt:
            out.append([nxt, a - 1])
        nxt = b + 1
        if nxt > hi:
            return out
    if nxt <= hi:
        out.append([nxt, hi])
    return out
cols = ["round", "C_start_ms", "C_end_ms", "C_ms", "B_sampled_at_ms", "B_tip_at_ms", "B_wait_ms",
        "A_live_hi", "C_live_hi", "B_live_hi", "A_tip", "C_tip", "B_tip", "A_lag_s", "C_lag_s", "B_lag_s",
        "ranges_A_C_B", "missing_A_C_B", "missing_is_gaps_A_C_B", "floor_A_C_B", "count_changed", "result", "detail"]
out = open(ev + "/r2-rounds.tsv", "w")
out.write("\t".join(cols) + "\n")
passed = changed = 0
for k in range(1, rounds + 1):
    fails, notes, skipped = [], [], False
    A = B = C = None
    try:
        A = dash(status())
    except Exception as e:
        fails.append("A: %s" % e)
    c0 = ms()
    p = subprocess.run([binp, "coverage", "--json", "--config", cfg], stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE, universal_newlines=True)
    c1 = ms()
    open("%s/r2-coverage-%d.json" % (ev, k), "w").write(p.stdout)
    try:
        C = cov(json.loads(p.stdout))
    except Exception as e:
        fails.append("C: exit %d %s" % (p.returncode, e))
    while ms() < c1 + 10000:
        try:
            s = dash(status())
            if s["at"] >= c1 + 2000 and s["tip_at"] is not None and s["tip_at"] > c1:
                B = s
                break
        except Exception:
            pass
        time.sleep(0.2)
    if B is None:
        fails.append("no B with sampled_at >= C_end + 2 s and tip_at > C_end within 10 s")
    ident = []
    for name, X in (("A", A), ("C", C), ("B", B)):
        if X is None:
            ident.append("-")
        elif X["missing"] == gaps(X["ranges"], X["floor"]):
            ident.append("yes")
        else:
            ident.append("no")
            fails.append("missing %s != gaps(ranges, floor): missing=%s gaps=%s" % (name, X["missing"], gaps(X["ranges"], X["floor"])))
    if A and B and C:
        if C["floor"] not in (A["floor"], B["floor"]):
            fails.append("floor A=%s C=%s B=%s" % (A["floor"], C["floor"], B["floor"]))
        for f in ("live_hi", "stored_checkpoints", "store_bytes", "tip"):
            a, c, b = A[f], C[f], B[f]
            if a is None or c is None or b is None or not a <= c <= b:
                fails.append("%s A=%s C=%s B=%s" % (f, a, c, b))
        ra, rc, rb = A["ranges"], C["ranges"], B["ranges"]
        if len(rc) not in (len(ra), len(rb)):
            fails.append("range count A=%d C=%d B=%d" % (len(ra), len(rc), len(rb)))
        elif len(ra) == len(rb) == len(rc):
            for i in range(len(rc)):
                if not rb[i][0] <= rc[i][0] <= ra[i][0]:
                    fails.append("range %d lower A=%d C=%d B=%d" % (i, ra[i][0], rc[i][0], rb[i][0]))
                if not ra[i][1] <= rc[i][1] <= rb[i][1]:
                    fails.append("range %d upper A=%d C=%d B=%d" % (i, ra[i][1], rc[i][1], rb[i][1]))
        else:
            skipped = True
            notes.append("range count changed A=%d B=%d: per-boundary bracket not applicable" % (len(ra), len(rb)))
        for name, X in (("A", A), ("B", B)):
            if X["tip"] is None or X["live_hi"] is None or X["lag_cp"] != X["tip"] - X["live_hi"]:
                fails.append("%s lag_cp=%s tip=%s live_hi=%s" % (name, X["lag_cp"], X["tip"], X["live_hi"]))
        tc = (c0 + c1) / 2
        near = A if abs(tc - A["at"]) <= abs(B["at"] - tc) else B
        if C["lag_s"] is None or near["lag_s"] is None or abs(C["lag_s"] - near["lag_s"]) > 2:
            fails.append("lag_s C=%s nearest=%s" % (C["lag_s"], near["lag_s"]))
    ok = not fails
    passed += ok
    changed += skipped
    g = lambda X, f: "" if X is None else X[f]
    row = [k, c0, c1, c1 - c0, g(B, "at"), g(B, "tip_at"), "" if B is None else B["at"] - c1,
           g(A, "live_hi"), g(C, "live_hi"), g(B, "live_hi"), g(A, "tip"), g(C, "tip"), g(B, "tip"),
           g(A, "lag_s"), g(C, "lag_s"), g(B, "lag_s"),
           "/".join(str(len(X["ranges"])) if X else "-" for X in (A, C, B)),
           "/".join(str(len(X["missing"])) if X else "-" for X in (A, C, B)), "/".join(ident),
           "/".join(str(g(X, "floor")) if X else "-" for X in (A, C, B)), int(skipped),
           "PASS" if ok else "FAIL", "; ".join(fails + notes)]
    out.write("\t".join(str(x) for x in row) + "\n")
    out.flush()
    print("round=%d C_start=%d C_end=%d B.sampled_at_ms=%s B.tip_at_ms=%s live_hi=%s/%s/%s tip=%s/%s/%s ranges=%s missing=%s missing_is_gaps=%s floor=%s count_changed=%d %s %s"
          % (k, c0, c1, g(B, "at"), g(B, "tip_at"), g(A, "live_hi"), g(C, "live_hi"), g(B, "live_hi"),
             g(A, "tip"), g(C, "tip"), g(B, "tip"), row[16], row[17], row[18], row[19], int(skipped), "PASS" if ok else "FAIL",
             "; ".join(fails + notes)))
    sys.stdout.flush()
print("rounds=%d passed=%d count_changed=%d" % (rounds, passed, changed))
PY
)
  printf '%s\n' "$out" | sed -e '$d' | while IFS= read -r l; do log "R2 $l"; done
  last=$(printf '%s\n' "$out" | tail -n 1)
  r_sub "rounds run" "$(kv "$last" rounds)" eq "$R2_ROUNDS"
  r_sub "rounds passed" "$(kv "$last" passed)" eq "$R2_ROUNDS"
  r_sub "rounds with a count change, so no boundary check (count_changed)" "$(kv "$last" count_changed)" le 2
  r_end "A <= coverage <= B in all $R2_ROUNDS rounds (r2-rounds.tsv)"
}

r3() {
  local i a b
  r_begin R3 "free_bytes vs df within 1 %, $R3_ROUNDS rounds"
  for i in $(seq 1 "$R3_ROUNDS"); do
    a=$(sval 'd["storage"]["free_bytes"]')
    b=$(free_bytes "$STORE")
    echo "round=$i api_free_bytes=$a df_avail_bytes=$b" >> "$EV/r3-free.txt"
    r_sub "round $i: api $a vs df $b within 1 %" "$(within_pct "$a" "$b" 1)" eq true
    sleep 1
  done
  r_end "free space on the page = df Avail within 1 %"
}

r4() {
  local nl nb n1 n2
  r_begin R4 "Pause / Resume through the API"
  ctrl_copy "$WORK/control-before-pause.toml"
  nl=$(log_lines "$LIVE_LOG")
  nb=$(log_lines "$BF_LOG")
  r_sub "POST paused=true" "$(post_control pause '{"paused":true}')" eq 200
  diff "$WORK/control-before-pause.toml" "$CTRL" > "$EV/r4-pause.diff" || true
  r_sub "control.toml diff is the paused line only" "$(diff_only_key "$EV/r4-pause.diff" paused)" eq true
  r_sub "live log paused=true within 10 s" "$(yes_if wait_until 10 new_has "$LIVE_LOG" "$nl" 'paused=true')" eq yes
  r_sub "backfill log paused=true within 10 s" "$(yes_if wait_until 10 new_has "$BF_LOG" "$nb" 'paused=true')" eq yes
  r_sub "status-live control_applied.paused = true within 10 s" "$(yes_if wait_until 10 applied_paused_is live true)" eq yes
  r_sub "status-backfill control_applied.paused = true within 10 s" "$(yes_if wait_until 10 applied_paused_is backfill true)" eq yes
  sleep 30
  n1=$(bf_n)
  sleep 60
  n2=$(bf_n)
  echo "paused: N after 30 s settle=$n1, 60 s later=$n2" >> "$EV/r4-n.txt"
  r_sub "backfill N is known" "$(yes_if is_int "$n1")" eq yes
  r_sub "backfill N unchanged over 60 s while paused" "$n2" eq "$n1"
  ctrl_copy "$WORK/control-before-resume.toml"
  nl=$(log_lines "$LIVE_LOG")
  nb=$(log_lines "$BF_LOG")
  r_sub "POST paused=false" "$(post_control resume '{"paused":false}')" eq 200
  diff "$WORK/control-before-resume.toml" "$CTRL" > "$EV/r4-resume.diff" || true
  r_sub "control.toml diff is the paused line only" "$(diff_only_key "$EV/r4-resume.diff" paused)" eq true
  r_sub "live log paused=false within 10 s" "$(yes_if wait_until 10 new_has "$LIVE_LOG" "$nl" 'paused=false')" eq yes
  r_sub "backfill log paused=false within 10 s" "$(yes_if wait_until 10 new_has "$BF_LOG" "$nb" 'paused=false')" eq yes
  r_sub "backfill N advances within 120 s after resume" "$(yes_if wait_until 120 bf_n_gt "$n2")" eq yes
  echo "resumed: N=$(bf_n)" >> "$EV/r4-n.txt"
  r_end "Pause stops backfill only and Resume restarts it; file keeps every other line"
}

r5() {
  local cap n nl nb sha hand
  cap=$(sed -n 's/^[[:space:]]*max_streams_cap[[:space:]]*=[[:space:]]*\([0-9_]*\).*/\1/p' "$CFG" | tail -n 1 | tr -d _)
  r_begin R5 "stream control 1..=${cap:-?}"
  r_sub "max_streams_cap read from $(basename "$CFG")" "$(yes_if is_int "$cap")" eq yes
  if is_int "$cap"; then
    for n in 1 "$cap"; do
      nl=$(log_lines "$LIVE_LOG")
      nb=$(log_lines "$BF_LOG")
      r_sub "POST max_streams=$n" "$(post_control "streams-$n" "{\"max_streams\":$n}")" eq 200
      r_sub "control.toml has max_streams = $n" "$(yes_if grep -Eq "^[[:space:]]*max_streams[[:space:]]*=[[:space:]]*${n}[[:space:]]*(#.*)?$" "$CTRL")" eq yes
      r_sub "live log streams=$n reason=control within 10 s" "$(yes_if wait_until 10 new_has "$LIVE_LOG" "$nl" "streams=$n reason=control")" eq yes
      r_sub "backfill log streams=$n reason=control within 10 s" "$(yes_if wait_until 10 new_has "$BF_LOG" "$nb" "streams=$n reason=control")" eq yes
      r_sub "status-live archive.streams = $n within 10 s" "$(yes_if wait_until 10 file_streams_is live "$n")" eq yes
      r_sub "status-backfill archive.streams = $n within 10 s" "$(yes_if wait_until 10 file_streams_is backfill "$n")" eq yes
    done
    sha=$(sha256_of "$CTRL")
    for n in $((cap + 1)) 0; do
      r_sub "POST max_streams=$n refused" "$(post_control "streams-$n" "{\"max_streams\":$n}")" eq 400
    done
    r_sub "control.toml bytes unchanged after the refused POSTs" "$(sha256_of "$CTRL")" eq "$sha"
    hand=$((cap + 5))
    nl=$(log_lines "$LIVE_LOG")
    nb=$(log_lines "$BF_LOG")
    set_key_by_hand max_streams "$hand"
    r_sub "live log reason=cap within 10 s of max_streams = $hand by hand" "$(yes_if wait_until 10 new_has "$LIVE_LOG" "$nl" 'reason=cap')" eq yes
    r_sub "backfill log reason=cap within 10 s" "$(yes_if wait_until 10 new_has "$BF_LOG" "$nb" 'reason=cap')" eq yes
    r_sub "status-live archive.streams = cap $cap" "$(yes_if wait_until 10 file_streams_is live "$cap")" eq yes
    r_sub "status-backfill archive.streams = cap $cap" "$(yes_if wait_until 10 file_streams_is backfill "$cap")" eq yes
    sleep 2
    http_get /api/status "$EV/r5-status-hand-edit.json" >/dev/null
    r_sub "page shows the file value" "$(jget "$EV/r5-status-hand-edit.json" 'd["control"]["file"]["max_streams"]')" eq "$hand"
    r_sub "page shows the applied value (live)" "$(jget "$EV/r5-status-hand-edit.json" 'd["archive"]["live"]["data"]["streams"]')" eq "$cap"
    r_sub "page shows the applied value (backfill)" "$(jget "$EV/r5-status-hand-edit.json" 'd["archive"]["backfill"]["data"]["streams"]')" eq "$cap"
    set_key_by_hand max_streams "$cap"
  fi
  r_end "max_streams N in 1..=cap written; outside refused with the file unchanged; hand edit above cap clamped"
}

r9() {
  local n max avg
  r_begin R9 "dashboard open $DASH_OPEN_SECS s: lag, tick p99, CPU, no fsync"
  stop_pid "$CPU_PID"
  stop_pid "$SSE_PID"
  n=$(grep -c '^event: sample' "$EV/r9-sse.txt" || true)
  r_sub "SSE samples received by the open stream" "$n" ge "$((DASH_OPEN_SECS / 2))"
  coverage_json r9
  r_sub "coverage lag_s <= $LAG_MAX_S at the end" "$(jget "$EV/coverage-r9.json" "d['lag_s'] is not None and d['lag_s'] <= $LAG_MAX_S")" eq true
  grep 'tick p99' "$D1_LOG" > "$EV/r9-tick-p99.txt" || true
  r_sub "tick p99 lines in the dashboard log" "$(log_lines "$EV/r9-tick-p99.txt")" ge 1
  max=$(sed -n 's/.*tick p99 \([0-9.]*\) ms.*/\1/p' "$EV/r9-tick-p99.txt" | sort -n | tail -n 1)
  r_sub "worst tick p99 ${max:-none} ms <= 100" "$(py_le "${max:-x}" 100)" eq true
  avg=$(awk '{ s += $1; n++ } END { if (n) printf "%.2f", s / n }' "$EV/r9-cpu.txt")
  r_sub "average ps %cpu of suix dash ${avg:-none} over $(log_lines "$EV/r9-cpu.txt") samples <= 5" "$(py_le "${avg:-x}" 5)" eq true
  r_sub "fsync calls in indexer/src/status.rs" "$(grep -Ec '\.sync_all\(|\.sync_data\(|fsync\(' "$REPO/indexer/src/status.rs" || true)" eq 0
  r_end "lag <= 60 s, tick p99 <= 100 ms, CPU <= 5 %, no fsync in the status writer"
}

r7() {
  local seeded="" f
  r_begin R7 "24 h history across reload and restart"
  r_sub "page reload GET /" "$(http_get / "$EV/page-reload.html")" eq 200
  for f in reload restart; do
    if [ "$f" = restart ]; then
      dash_stop
      seeded=$(seed_old_segment)
      echo "seeded=$seeded" >> "$EV/r7-seed.txt"
      r_sub "seeded a 25 h old history segment" "$(if [ -n "$seeded" ] && [ -f "$seeded" ]; then echo yes; else echo no; fi)" eq yes
      dash_start restart || die "dash did not start again (dash-restart.log)"
    fi
    r_sub "GET /api/history after $f" "$(http_get /api/history "$EV/r7-history-$f.json")" eq 200
    r_sub "history after $f holds >= $DASH_OPEN_SECS s of 60 s buckets ($(jget "$EV/r7-history-$f.json" 'len(d["buckets"])') buckets)" \
      "$(jget "$EV/r7-history-$f.json" "len(d['buckets']) * d['bucket_ms'] >= $DASH_OPEN_SECS * 1000")" eq true
    r_sub "no bucket older than 24 h after $f" "$(jget "$EV/r7-history-$f.json" 'all(b["start_ms"] > d["now_ms"] - 86400000 for b in d["buckets"])')" eq true
  done
  r_sub "restart kept the buckets of before" "$(jget "$EV/r7-history-restart.json" 'len(d["buckets"])')" ge "$(jget "$EV/r7-history-reload.json" 'len(d["buckets"])')"
  r_sub "the 25 h old segment file is deleted" "$(if [ -n "$seeded" ] && [ ! -e "$seeded" ]; then echo deleted; else echo present; fi)" eq deleted
  r_end "history survives reload and restart; nothing older than 24 h"
}

r6() {
  local pct thr free fthr t0 left
  r_begin R6 "alerts fire while over and clear when back under"
  pct=$(sval '[a["value"] for a in d["alerts"] if a["id"] == "store"][0]')
  thr=$(python3 -c 'import sys; print("%.6f" % (float(sys.argv[1]) * 0.99))' "$pct" 2>/dev/null || echo 0)
  free=$(sval 'd["storage"]["free_bytes"]')
  is_int "$free" || free=0
  fthr=$((free + 1000000000))
  echo "store_pct=$pct store_threshold=$thr free=$free free_threshold=$fthr" >> "$EV/r6-alerts.txt"
  dash_stop
  dash_start store --alert-store-pct "$thr" || die "dash did not start (dash-store.log)"
  r_sub "store alert fires with --alert-store-pct $thr (store at $pct %)" "$(yes_if wait_until 10 alert_is store true)" eq yes
  dash_stop
  dash_start free --alert-free-bytes "$fthr" || die "dash did not start (dash-free.log)"
  r_sub "free alert fires with --alert-free-bytes $fthr (free $free)" "$(yes_if wait_until 10 alert_is free true)" eq yes
  dash_stop
  dash_start defaults || die "dash did not start (dash-defaults.log)"
  r_sub "store alert clear at the default 90 %" "$(yes_if wait_until 10 alert_is store false)" eq yes
  r_sub "free alert clear at the default 10 GB" "$(yes_if wait_until 10 alert_is free false)" eq yes
  r_sub "lag alert clear before live stops" "$(yes_if wait_until 10 alert_is lag false)" eq yes
  t0=$(epoch)
  stop_pid "$LIVE_PID"
  log "live stopped (pid $LIVE_PID, SIGTERM), exit $EXIT_RC"
  left=$(( t0 + LAG_FIRE_SECS - $(epoch) ))
  [ "$left" -gt 0 ] || left=1
  r_sub "lag alert fires within $LAG_FIRE_SECS s of SIGTERM to live" "$(yes_if wait_until "$left" alert_is lag true)" eq yes
  echo "lag alert seen firing $(( $(epoch) - t0 )) s after SIGTERM" >> "$EV/r6-alerts.txt"
  LIVE_LOG=$EV/live-2.log
  start_bg "$LIVE_LOG" "$BIN" live --config "$CFG"
  LIVE_PID=$BG_PID
  t0=$(epoch)
  r_sub "lag alert clears once lag_s <= $LAG_MAX_S after live restarts" "$(yes_if wait_until "$LAG_CLEAR_MAX_SECS" lag_cleared)" eq yes
  echo "lag alert clear $(( $(epoch) - t0 )) s after the live restart" >> "$EV/r6-alerts.txt"
  r_end "lag, store and free alerts fire and clear"
}

r8() {
  local u1 b1 hi1 hi2
  r_begin R8 "kill -9 of the dashboard leaves live and backfill alone"
  kill9 "$DASH_PID"
  log "dash killed (pid $DASH_PID, kill -9)"
  u1=$(jget "$(status_file live)" 'd["updated_at_ms"]')
  b1=$(jget "$(status_file backfill)" 'd["updated_at_ms"]')
  coverage_json r8a
  hi1=$(jget "$EV/coverage-r8a.json" 'd["live_hi"]')
  sleep "$R8_GAP_SECS"
  coverage_json r8b
  hi2=$(jget "$EV/coverage-r8b.json" 'd["live_hi"]')
  r_sub "live_hi advances across two coverage runs $R8_GAP_SECS s apart ($hi1 -> $hi2)" "$hi2" gt "$hi1"
  r_sub "status-live.json keeps updating" "$(jget "$(status_file live)" 'd["updated_at_ms"]')" gt "$u1"
  r_sub "status-backfill.json keeps updating" "$(jget "$(status_file backfill)" 'd["updated_at_ms"]')" gt "$b1"
  r_sub "live still running" "$(yes_if alive "$LIVE_PID")" eq yes
  r_sub "backfill still running" "$(yes_if alive "$BF_PID")" eq yes
  r_end "the dashboard dying never stops or changes the indexer"
}

main() {
  local busy left role f pid found m0 m1
  need_bin "$SUIX"
  echo "knobs: SCRATCH=$SCRATCH SMOKE=$SMOKE_RUN DASH_LISTEN=$DASH_LISTEN DASH_OPEN_SECS=$DASH_OPEN_SECS R1_CHANGES=$R1_CHANGES R2_ROUNDS=$R2_ROUNDS R3_ROUNDS=$R3_ROUNDS LAG_FIRE_SECS=$LAG_FIRE_SECS LAG_CLEAR_MAX_SECS=$LAG_CLEAR_MAX_SECS R8_GAP_SECS=$R8_GAP_SECS R10_REMOTE_OUT=$R10_REMOTE_OUT SCRATCH_STORE_MAX_BYTES=$SCRATCH_STORE_MAX_BYTES SCRATCH_BACKFILL_MAX_BYTES=$SCRATCH_BACKFILL_MAX_BYTES FLOOR_TIME=$FLOOR_TIME" >> "$EV/run-info.txt"
  if [ "$SMOKE_RUN" = 1 ]; then smoke "SMOKE=1"; fi
  if ! is_int "$DASH_OPEN_SECS" || [ "$DASH_OPEN_SECS" -lt 600 ]; then smoke "DASH_OPEN_SECS=$DASH_OPEN_SECS < 600"; fi
  if ! is_int "$R1_CHANGES" || [ "$R1_CHANGES" -lt 20 ]; then smoke "R1_CHANGES=$R1_CHANGES < 20"; fi
  if ! is_int "$R2_ROUNDS" || [ "$R2_ROUNDS" -lt 10 ]; then smoke "R2_ROUNDS=$R2_ROUNDS < 10"; fi
  if ! is_int "$R3_ROUNDS" || [ "$R3_ROUNDS" -lt 5 ]; then smoke "R3_ROUNDS=$R3_ROUNDS < 5"; fi

  # Busy port: FAIL before anything starts; never another port (plan unit 5 amendment).
  if port_busy "$DASH_PORT"; then
    busy=$(listeners "$DASH_PORT" | tr '\n' ' ')
    check_ok "port $DASH_PORT of DASH_LISTEN=$DASH_LISTEN is already in use (listener: ${busy:-a connect to 127.0.0.1:$DASH_PORT was answered}); free it or set DASH_LISTEN to a free 127.0.0.1 port" false
    return 0
  fi
  log "port $DASH_PORT (DASH_LISTEN=$DASH_LISTEN) is free"

  HIST=$WORK/history
  if [ "$SCRATCH" = 1 ]; then
    STORE=$WORK/store
    CFG=$WORK/suix.toml
    set -- "store_max_bytes=$SCRATCH_STORE_MAX_BYTES" "backfill_max_bytes=$SCRATCH_BACKFILL_MAX_BYTES"
    [ -z "$FLOOR_TIME" ] || set -- "$@" "floor_time=\"$FLOOR_TIME\""
    make_config "$CFG" "$STORE" "$@"
    write_control
    CTRL=$WORK/control.toml
  else
    [ -f "$SUIX_CONFIG" ] || die "SUIX_CONFIG $SUIX_CONFIG not found (or use SCRATCH=1)"
    CFG=$SUIX_CONFIG
    cp "$CFG" "$EV/config-$(basename "$CFG")"
    STORE=$(conf_path store_dir "")
    CTRL=$(conf_path control_path control.toml)
    for role in live backfill; do
      f=$(status_file "$role")
      [ -f "$f" ] || continue
      pid=$(jget "$f" 'd["pid"] if d["state"] != "exited" else 0')
      if is_int "$pid" && [ "$pid" != 0 ] && alive "$pid"; then
        die "suix $role (pid $pid) is running on $STORE: stop it first; 07 starts live and backfill itself"
      fi
    done
    found=$(suix_running)
    [ -z "$found" ] || die "suix live/backfill already running, nothing started (stop it first; 07 starts its own): $(printf '%s' "$found" | tr '\n' ';')"
    m0=$(wm_mtimes)
    sleep 10
    m1=$(wm_mtimes)
    [ "$m0" = "$m1" ] || die "watermarks of $STORE moved during a 10 s watch, nothing started: before [$(printf '%s' "$m0" | tr '\n' ';')] after [$(printf '%s' "$m1" | tr '\n' ';')]"
    log "no suix live/backfill process and watermarks unchanged for 10 s"
  fi
  ctrl_save
  # set +e: under set -e, (exit $rc) would end the trap before _on_exit (cleanup and the result line).
  trap 'rc=$?; set +e; trap "" PIPE; exit_out; restore_control; (exit $rc); _on_exit' EXIT
  { echo "store=$STORE"; echo "control=$CTRL"; echo "history=$HIST"; } >> "$EV/run-info.txt"

  LIVE_LOG=$EV/live-1.log
  BF_LOG=$EV/backfill.log
  start_bg "$LIVE_LOG" "$BIN" live --config "$CFG"
  LIVE_PID=$BG_PID
  wait_for_file "$STORE/_suix/state.json" 180 || die "live wrote no _suix/state.json in 180 s (see live-1.log)"
  start_bg "$BF_LOG" "$BIN" backfill --config "$CFG"
  BF_PID=$BG_PID
  wait_for_file "$(status_file backfill)" 60 || die "backfill wrote no status file in 60 s (see backfill.log)"
  sleep "$WARMUP_SECS"
  alive "$LIVE_PID" || die "live exited during the warm-up (see live-1.log)"
  alive "$BF_PID" || die "backfill exited during the warm-up (see backfill.log)"
  dash_start 1 || die "suix dash gave no /api/status 200 in 60 s (see dash-1.log)"
  D1_LOG=$DASH_LOG
  DASH_T0=$(epoch)
  start_bg "$EV/r9-sse.txt" curl --noproxy '*' -sN "$BASE/api/events"
  SSE_PID=$BG_PID
  : > "$EV/r9-cpu.txt"
  cpu_sampler "$DASH_PID" "$EV/r9-cpu.txt" &
  CPU_PID=$!
  PIDS="$PIDS $CPU_PID"

  r10
  r1
  r2
  r3
  r4
  r5
  left=$(( DASH_T0 + DASH_OPEN_SECS - $(epoch) ))
  if [ "$left" -gt 0 ]; then log "dashboard open $(( $(epoch) - DASH_T0 )) s; waiting $left s more"; sleep "$left"; fi
  r9
  r7
  r6
  r8
  stop_pid "$BF_PID"
  log "backfill stopped (SIGTERM), exit $EXIT_RC"
  stop_pid "$LIVE_PID"
  log "live stopped (SIGTERM), exit $EXIT_RC"
  restore_control
}

exec 3>&1 # exit_out's way to the terminal when tee is gone
run_main 07-dash main

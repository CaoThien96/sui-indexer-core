#!/usr/bin/env bash
# Prove "suix live then suix coverage" on a fresh store and keep evidence.
# Usage: live-coverage.sh <evidence_dir> [run_seconds=60] [min_span=200]
# Env:   SUIX=<path to suix binary> (default: $CARGO_TARGET_DIR/release/suix, else indexer/target/release/suix)
#        WORK=<scratch dir for config + store> (default: mktemp -d /tmp/suix-verify.XXXXXX)
# Run from the repo root. Starts one "suix live", stops only that PID, never deletes anything.
# Exit 0 = every check passed; 1 = a check failed (see <evidence_dir>/checks.txt); 2 = setup error.
set -u
evid=${1:?usage: live-coverage.sh <evidence_dir> [run_seconds] [min_span]}
secs=${2:-60}
min_span=${3:-200}
suix=${SUIX:-${CARGO_TARGET_DIR:-indexer/target}/release/suix}
[ -x "$suix" ] || { echo "suix binary not found at $suix (build: cd indexer && cargo build --release)" >&2; exit 2; }
[ -f config/suix.example.toml ] || { echo "run from the repo root" >&2; exit 2; }
work=${WORK:-$(mktemp -d /tmp/suix-verify.XXXXXX)}
mkdir -p "$evid" "$work"
evid=$(cd "$evid" && pwd)
store="$work/store"
cfg="$work/suix.toml"
sed "s#^store_dir = .*#store_dir = \"$store\"#" config/suix.example.toml > "$cfg"
cp "$cfg" "$evid/config-used.toml"
{ echo "work=$work"; echo "suix=$suix"; sha256sum "$suix"; git rev-parse HEAD; date '+start %F %T %z'; } > "$evid/run-info.txt"

checks="$evid/checks.txt"; : > "$checks"; fail=0
check() { # name, then a command; records PASS/FAIL
  name=$1; shift
  if "$@" >/dev/null 2>&1; then echo "PASS  $name" >> "$checks"; else echo "FAIL  $name" >> "$checks"; fail=1; fi
}

# Doctor (read-only, before launch): coverage on a missing store must refuse and create nothing.
"$suix" coverage --json --config "$cfg" > "$evid/doctor-coverage.out" 2>&1; doc=$?
echo "exit $doc" >> "$evid/doctor-coverage.out"
check "doctor: coverage on missing store exits non-zero" test "$doc" -ne 0
check "doctor: coverage created no store dir" test ! -e "$store"

# Launch
"$suix" live --config "$cfg" > "$evid/live.log" 2>&1 &
pid=$!
echo "$pid" > "$evid/live.pid"
ready=0
for _ in $(seq 1 60); do
  if grep -q 'Updated watermark' "$evid/live.log"; then ready=1; break; fi
  kill -0 "$pid" 2>/dev/null || break
  sleep 1
done
check "launch: ready (first 'Updated watermark' within 60 s)" test "$ready" -eq 1

# Drive: let it run, then a graceful stop of our PID only.
sleep "$secs"
kill -TERM "$pid" 2>/dev/null
for _ in $(seq 1 30); do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
if kill -0 "$pid" 2>/dev/null; then kill -KILL "$pid"; echo "forced SIGKILL" >> "$evid/live.log"; fi
wait "$pid" 2>/dev/null; echo "live exit $?" >> "$evid/run-info.txt"
check "live: graceful 'live stopped' logged" grep -q 'live stopped' "$evid/live.log"

"$suix" coverage --json --config "$cfg" > "$evid/coverage.json" 2> "$evid/coverage.stderr"; cov=$?
check "coverage: exit 0" test "$cov" -eq 0

# Evidence of resulting state
cp "$store/_suix/state.json" "$evid/state.json" 2>/dev/null
cp "$store/_metadata/watermarks/checkpoint_blob.json" "$evid/watermark.json" 2>/dev/null
cp "$store/_suix/live_bytes" "$evid/live_bytes" 2>/dev/null
blobs=$(find "$store" -maxdepth 1 -name '*.binpb.zst' | wc -l)
temps=$(find "$store" -name '*.tmp-*' | wc -l)
disk=$(find "$store" -maxdepth 1 -name '*.binpb.zst' -printf '%s\n' | awk '{s+=$1} END {print s+0}')
{ echo "blobs=$blobs"; echo "temps=$temps"; echo "blob_bytes_on_disk=$disk"; } > "$evid/store-summary.txt"

python3 - "$evid/coverage.json" "$min_span" "$disk" > "$evid/coverage-checks.txt" <<'PY'
import json, sys
r = json.load(open(sys.argv[1])); min_span = int(sys.argv[2]); disk = int(sys.argv[3])
ok = True
def c(name, cond):
    global ok
    print(("PASS  " if cond else "FAIL  ") + name); ok &= bool(cond)
rng = r.get("ranges") or []
span = rng[0][1] - rng[0][0] if rng else None
c("one stored range", len(rng) == 1)
c("range starts at L0", bool(rng) and rng[0][0] == r.get("l0"))
c("hi - L0 >= %d (got %s)" % (min_span, span), span is not None and span >= min_span)
c("no missing ranges", r.get("missing") == [])
c("store_bytes == blob bytes on disk (%s vs %d)" % (r.get("store_bytes"), disk), r.get("store_bytes") == disk)
c("fullnode lag available", r.get("fullnode_height") is not None)
sys.exit(0 if ok else 1)
PY
cat "$evid/coverage-checks.txt" >> "$checks"; grep -q '^FAIL' "$evid/coverage-checks.txt" && fail=1
check "store: no temp files left" test "$temps" -eq 0
date '+end %F %T %z' >> "$evid/run-info.txt"
cat "$checks"
exit $fail

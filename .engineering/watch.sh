#!/usr/bin/env bash
# Post-merge watch for eng-release-ops. Runs the read-only checks the human listed under `watch:`
# in .engineering/project.yaml, logs each result to the task's run log, never deploys or rolls back.
# Usage: .engineering/watch.sh <slug> [--rounds N] [--interval SECONDS]
#   default: one pass. With --rounds, repeats N passes, sleeping --interval seconds between them
#   (default interval_minutes from project.yaml).
# Each check first goes through the guard rules; a check the guard would deny or ask about is
# skipped as BLOCKED. Exit 0 all checks ok (or none listed), 1 any check failed.
set -u
slug=${1:?usage: watch.sh <slug> [--rounds N] [--interval SECONDS]}; shift
case "$slug" in *[!A-Za-z0-9._-]*) echo "watch.sh: bad slug" >&2; exit 64;; esac
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cfg="$root/.engineering/project.yaml"
rounds=1
interval=$(sed -n 's/^  interval_minutes: *\([0-9][0-9]*\).*/\1/p' "$cfg" 2>/dev/null | head -1); interval=$(( ${interval:-10} * 60 ))
while [ $# -gt 0 ]; do
  case $1 in --rounds) rounds=$2; shift 2 ;; --interval) interval=$2; shift 2 ;; *) echo "watch.sh: unknown option $1" >&2; exit 64 ;; esac
done
checks=()
while IFS= read -r c; do [ -n "$c" ] && checks+=("$c"); done < <(awk '
  /^watch:/ { w=1; next } w && /^[^ #]/ { w=0 }
  w && /^  checks:/ { c=1; next } w && c && /^  [^ -]/ { c=0 }
  w && c && /^    - / { sub(/^    - */, ""); gsub(/^"|"$/, ""); gsub(/\\"/, "\""); print }' "$cfg" 2>/dev/null)
logit() { "$root/.engineering/runlog.sh" add "$slug" WATCH "$1" --note "$2" >/dev/null 2>&1 || true; }
if [ ${#checks[@]} -eq 0 ]; then
  echo "WATCH: no checks under watch.checks in project.yaml. Nothing was watched; say so in the report."
  logit none "no watch checks configured"
  exit 0
fi
guard="$root/.engineering/hooks/guard.py"
fail=0
for ((r = 1; r <= rounds; r++)); do
  for c in "${checks[@]}"; do
    if command -v python3 >/dev/null 2>&1 && [ -f "$guard" ]; then
      verdict=$(python3 "$guard" check-command "$root" "$c" 2>/dev/null | head -1)
      case $verdict in allow) ;; *) echo "BLOCKED  $c  ($verdict)"; logit blocked "$c: $verdict"; fail=1; continue ;; esac
    fi
    out=$(mktemp)
    if command -v timeout >/dev/null 2>&1; then (cd "$root" && timeout 60 bash -c "$c") > "$out" 2>&1; rc=$?
    else (cd "$root" && bash -c "$c") > "$out" 2>&1; rc=$?; fi
    tailtxt=$(tail -c 200 "$out" | tr '\n\t' '  '); rm -f "$out"
    if [ $rc -eq 0 ]; then echo "ok       $c"; logit ok "$c"
    else echo "FAIL($rc) $c  $tailtxt"; logit fail "$c exit $rc: $tailtxt"; fail=1; fi
  done
  [ "$r" -lt "$rounds" ] && sleep "$interval"
done
if [ $fail -eq 0 ]; then echo "WATCH: PASS ($rounds pass(es), ${#checks[@]} check(s))"
else echo "WATCH: FAIL. Decide real or flaky with evidence. Real: .engineering/runlog.sh incident $slug \"<what broke>\" and draft an intent.md for the fix."; fi
exit $fail

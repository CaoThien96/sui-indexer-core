#!/usr/bin/env bash
# Count fix rounds for a task, force one re-plan, then escalate. A script counts, not the model.
# Usage: .engineering/round.sh <task-slug>              a check or verify failed and you want to retry
#        .engineering/round.sh <task-slug> --replanned  the architect wrote a new plan.md after REPLAN
#        .engineering/round.sh <task-slug> --status     print the state
#        .engineering/round.sh <task-slug> --reset      human only (the guard blocks agents)
# Flow: rounds 1..max_fix_rounds are fixes. One more failure prints REPLAN (exit 4): stop patching,
# eng-architect attacks the premise and rewrites plan.md, then `--replanned` (refused, exit 5, while
# plan.md is unchanged). After the re-plan, max_fix_rounds_after_replan more fixes; the next failure
# prints ESCALATE (exit 3) and the task goes to the human. Exit 0 = go ahead and retry.
set -u
task=${1:?usage: round.sh <task-slug> [--replanned|--status|--reset]}
case "$task" in *[!A-Za-z0-9._-]*) echo "round.sh: task slug may use letters, digits, . _ - only" >&2; exit 64;; esac
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cfg="$root/.engineering/project.yaml"
state="$root/.engineering/state"
mkdir -p "$state"
f="$state/$task.rounds"
cap() { v=$(sed -n "s/^  $1: *\([0-9][0-9]*\).*/\1/p" "$cfg" 2>/dev/null | head -1); echo "${v:-$2}"; }
max=$(cap max_fix_rounds 2)
max_after=$(cap max_fix_rounds_after_replan 1)
max_replans=$(cap max_replans 1)

phase=build n=0 replans=0 plan_sha=none
if [ -f "$f" ]; then
  if grep -q '^[0-9][0-9]*$' "$f"; then n=$(cat "$f")          # v0.3 state file: a bare count
  else
    kv() { v=$(sed -n "s/^$1=\([A-Za-z0-9_]*\)$/\1/p" "$f" | head -1); echo "${v:-$2}"; }
    phase=$(kv phase build); n=$(kv n 0); replans=$(kv replans 0); plan_sha=$(kv plan_sha none)
  fi
fi
save() { printf 'phase=%s\nn=%s\nreplans=%s\nplan_sha=%s\n' "$phase" "$n" "$replans" "$plan_sha" > "$f"; }
plan_file() {
  for p in "$root/.engineering/work/$task/plan.md" "$root/docs/plan.md"; do [ -f "$p" ] && { echo "$p"; return; }; done
}
hash() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
log() { # node status note
  if [ -x "$root/.engineering/runlog.sh" ] && [ -d "$root/.engineering/work/$task" ]; then
    "$root/.engineering/runlog.sh" add "$task" "$1" "$2" --note "$3" >/dev/null 2>&1 || true
  fi
}
limit() { if [ "$phase" = after_replan ]; then echo "$max_after"; else echo "$max"; fi; }

case "${2:-}" in
  --status) echo "$task: $n/$(limit) fix rounds (phase $phase, replans $replans/$max_replans)"; exit 0 ;;
  --reset) rm -f "$f"; echo "$task: reset"; exit 0 ;;
  --replanned)
    if [ "$phase" != replan_pending ]; then echo "round.sh: $task is not waiting for a re-plan (phase $phase)" >&2; exit 64; fi
    p=$(plan_file)
    if [ -z "$p" ] || [ "$(hash "$p")" = "$plan_sha" ]; then
      echo "REFUSED: plan.md is unchanged. The architect must attack the premise and rewrite the plan first." >&2
      exit 5
    fi
    phase=after_replan; n=0; replans=$((replans + 1)); save
    log REPLAN "done" "new plan accepted; $max_after fix round(s) left"
    echo "$task: re-planned. $max_after fix round(s) left, then ESCALATE."
    exit 0 ;;
  "") ;;
  *) echo "usage: round.sh <task-slug> [--replanned|--status|--reset]" >&2; exit 64 ;;
esac

case $phase in
  escalated) echo "ESCALATE: $task is with the human. Stop."; exit 3 ;;
  replan_pending) echo "REPLAN: $task waits for eng-architect to re-plan, then round.sh $task --replanned."; exit 4 ;;
esac
n=$((n + 1))
if [ "$n" -gt "$(limit)" ]; then
  if [ "$phase" = build ] && [ "$replans" -lt "$max_replans" ]; then
    phase=replan_pending
    p=$(plan_file); if [ -n "$p" ]; then plan_sha=$(hash "$p"); else plan_sha=none; fi
    save
    log REPLAN start "fix rounds used: $max"
    echo "REPLAN: $task used $max fix rounds. Stop patching. Hand eng-architect the evidence to attack the premise"
    echo "(requirement, data model, plan assumptions) and rewrite plan.md, then run: round.sh $task --replanned"
    exit 4
  fi
  phase=escalated; save
  log ESCALATE escalated "failed after re-plan"
  echo "ESCALATE: $task still fails after the re-plan. Stop, write what you know to decisions.tsv, and hand back to the human with the evidence."
  exit 3
fi
save
echo "$task: fix round $n of $(limit) (phase $phase)"

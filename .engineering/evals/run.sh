#!/usr/bin/env bash
# Eval runner skeleton: one clean worktree per task, agent runs the prompt, check.sh decides.
# Usage: run.sh [--dry-run] [task-id ...]
# Env: ENG_AGENT_CMD (required unless --dry-run)  command that takes the prompt as its last argument
#      ENG_JUDGE_CMD (optional)                   judge CLI, different model family, reads stdin
#      ENG_EVAL_TIMEOUT (default 1800 seconds)
set -u
root=$(git rev-parse --show-toplevel) || exit 1
dir="$root/.engineering/evals"
dry=0; [ "${1:-}" = --dry-run ] && { dry=1; shift; }
banned='eval|judge|rubric|score|benchmark|candidate|arena|experiment'
ids=("$@")
if [ ${#ids[@]} -eq 0 ]; then
  for t in "$dir"/tasks/*/; do b=$(basename "$t"); [ "$b" = _template ] || ids+=("$b"); done
fi
[ ${#ids[@]} -gt 0 ] || { echo "no tasks in $dir/tasks (copy _template to start)"; exit 0; }
[ $dry -eq 1 ] || [ -n "${ENG_AGENT_CMD:-}" ] || { echo "set ENG_AGENT_CMD" >&2; exit 64; }
mkdir -p "$dir/results"
out="$dir/results/$(date +%Y%m%dT%H%M%S).tsv"
printf 'task\tresult\tseconds\tjudge\n' > "$out"
timeout_cmd=""; command -v timeout >/dev/null && timeout_cmd="timeout ${ENG_EVAL_TIMEOUT:-1800}"
pass=0; total=0
for id in "${ids[@]}"; do
  t="$dir/tasks/$id"
  prompt=$(cat "$t/prompt.md")
  if printf '%s' "$prompt" | grep -Eiq "(^|[^a-z])($banned)([^a-z]|$)"; then echo "SKIP $id: prompt leaks eval wording"; continue; fi
  base=$(tr -d '[:space:]' < "$t/base")
  if [ $dry -eq 1 ]; then echo "task $id base=$base prompt=$(printf '%s' "$prompt" | head -c 60)..."; continue; fi
  wt=$(mktemp -d "${TMPDIR:-/tmp}/work-XXXXXX")   # neutral, project-shaped name
  git -C "$root" worktree add -q --detach "$wt" "$base" || { echo "SKIP $id: bad base"; continue; }
  start=$(date +%s)
  # shellcheck disable=SC2086
  (cd "$wt" && $timeout_cmd $ENG_AGENT_CMD "$prompt") > "$wt.agent.log" 2>&1
  if (cd "$wt" && TASK_DIR="$t" bash "$t/check.sh") > "$wt.check.log" 2>&1; then r=PASS; pass=$((pass+1)); else r=FAIL; fi
  verdict=-
  if [ -n "${ENG_JUDGE_CMD:-}" ] && [ -f "$t/rubric.md" ]; then
    verdict=$( { echo "Rubric:"; cat "$t/rubric.md"; echo; echo "Change A:"; git -C "$wt" diff "$base"; } | $ENG_JUDGE_CMD 2>/dev/null | tail -1)
  fi
  total=$((total+1))
  printf '%s\t%s\t%s\t%s\n' "$id" "$r" "$(( $(date +%s) - start ))" "$verdict" >> "$out"
  echo "$r $id"
  git -C "$root" worktree remove --force "$wt"
done
[ $dry -eq 1 ] && exit 0
echo "pass rate: $pass/$total  ($out)"

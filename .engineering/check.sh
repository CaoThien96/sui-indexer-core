#!/usr/bin/env bash
# Stack-agnostic project checks. Same command locally, in hooks and in CI.
# Reads commands from .engineering/project.yaml (written by onboard-project.sh).
# Usage: .engineering/check.sh [--fast | --ci | --secrets-only]
#   default        lint, typecheck, test, secret scan of uncommitted + staged changes
#   --fast         lint, typecheck, secret scan (no tests)
#   --ci           everything incl. build, secret scan of ENG_BASE...HEAD
#   --secrets-only staged secret scan only (for a git pre-commit hook)
# Env: ENG_FIX_MODE=1 fails if test files changed since ENG_FIX_BASE (default HEAD).
#      ENG_ROLE=<ba|lead|architect|builder|verifier|release-ops> also runs scope.sh for that role (ENG_SCOPE_BASE = the brief's base SHA).
# On a task branch (<branch_prefix><slug>, default eng/<slug>) it also checks, locally:
#   gates        intent.md (and spec.md when the risk needs it) approved by the human (eng-approve)
#   risk classes migrations need `migration` marked in spec.md (FAIL); money, security and
#                public-api paths without their class marked print a WARN
set -u
unset RUNLOG_WRITER
mode=${1:-default}
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cd "$root" || exit 1
cfg=.engineering/project.yaml
fail=0
results=""

note() { results="${results}$1"$'\n'; }
get_cmd() { [ -f "$cfg" ] && sed -n "s/^  $1: \"\(.*\)\"\$/\1/p" "$cfg" | head -1 | sed 's/\\"/"/g'; }

run_step() { # name
  if [ $rounds_closed = 1 ]; then note "SKIP  $1 (rounds closed)"; return; fi
  c=$(get_cmd "$1")
  if [ -z "$c" ]; then note "SKIP  $1 (no command in $cfg)"; return; fi
  echo "==> $1: $c"
  if bash -c "$c"; then note "PASS  $1: $c"; else note "FAIL  $1: $c"; fail=1; fi
}

secret_scan() { # file holding diff text
  if [ $rounds_closed = 1 ]; then note "SKIP  secrets (rounds closed)"; return; fi
  pattern='(AKIA[0-9A-Z]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----|ghp_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{40,}|xox[baprs]-[A-Za-z0-9-]{10,}|sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{35}|(api[_-]?key|secret|passw(or)?d|token)["'"'"']?[[:space:]]*[:=][[:space:]]*["'"'"'][^"'"'"'[:space:]]{12,}["'"'"'])'
  hits=$(grep -E '^\+' "$1" | grep -Ev '^\+\+\+' | grep -Ei -- "$pattern" | grep -v 'eng-allow-secret' | head -5)
  if [ -n "$hits" ]; then
    note "FAIL  secrets: possible secret in added lines (mark a false positive with eng-allow-secret on the line)"
    echo "$hits" | sed 's/^/      /' | cut -c1-120 >&2
    fail=1
  else
    note "PASS  secrets"
  fi
}

env_files() { # file holding a file list
  if [ $rounds_closed = 1 ]; then note "SKIP  env files (rounds closed)"; return; fi
  bad=$(grep -E '(^|/)\.env(\.[^/]*)?$' "$1" | grep -Ev '\.(example|sample|template)$')
  if [ -n "$bad" ]; then note "FAIL  env files staged or changed: $(echo "$bad" | tr '\n' ' ')"; fail=1; fi
}

fix_integrity() {
  if [ $rounds_closed = 1 ]; then note "SKIP  fix mode (rounds closed)"; return; fi
  [ "${ENG_FIX_MODE:-0}" = 1 ] || return 0
  base=${ENG_FIX_BASE:-HEAD}
  changed=$( { git diff --name-only "$base"; git diff --name-only --cached "$base"; } 2>/dev/null | sort -u | \
    grep -E '(^|/)(tests?|spec|__tests__)/|(_test|\.test|\.spec|_spec)\.[A-Za-z]+$|(^|/)test_[^/]*\.py$')
  if [ -n "$changed" ]; then note "FAIL  fix mode: test files changed: $(echo "$changed" | tr '\n' ' ')"; fail=1; else note "PASS  fix mode: tests untouched"; fi
}

branch=$(git symbolic-ref --short -q HEAD 2>/dev/null || true)
prefix=$(sed -n 's/^  branch_prefix: *"\{0,1\}\([^"]*\)"\{0,1\}.*/\1/p' "$cfg" 2>/dev/null | head -1); prefix=${prefix:-eng/}
slug=""; case $branch in "$prefix"?*) slug=${branch#"$prefix"}; slug=${slug%%/*} ;; esac
gates() {
  if [ $rounds_closed = 1 ]; then note "SKIP  gates (rounds closed)"; return; fi
  if [ -z "$slug" ]; then note "SKIP  gates (not on a ${prefix}<task> branch)"; return; fi
  if ! grep -q '^  intent_approval: *human' "$cfg" 2>/dev/null; then note "SKIP  gates (gates.intent_approval is not human)"; return; fi
  if ! command -v python3 >/dev/null 2>&1; then note "FAIL  gates: python3 missing, cannot check approvals"; fail=1; return; fi
  if out=$(python3 .engineering/hooks/guard.py gate . "$branch" 2>&1); then note "PASS  gates: ${out#OPEN  }"; else note "FAIL  gates: ${out#CLOSED  }"; fail=1; fi
}
risk_classes() { # base
  if [ $rounds_closed = 1 ]; then note "SKIP  risk classes (rounds closed)"; return; fi
  [ -n "$slug" ] || return 0
  spec=.engineering/work/$slug/spec.md; grep -q '^phase: *greenfield' "$cfg" 2>/dev/null && spec=docs/spec.md
  names=$( { git diff --name-only "$1" 2>/dev/null; git diff --name-only --cached "$1" 2>/dev/null; git ls-files --others --exclude-standard; } | sort -u)
  marked() { [ -f "$spec" ] && grep -Eq "^[[:space:]]*-[[:space:]]*\[[xX]\][[:space:]]*$1" "$spec"; }
  hit() { printf '%s\n' "$names" | grep -Eiq "$1"; }
  if hit '(^|/)(migrations?|alembic|db/migrate|prisma/migrations)/|\.sql$|schema\.prisma$' && ! marked migration; then
    note "FAIL  risk classes: migration files changed but $spec does not mark 'migration' (gate H2)"; fail=1
  else note "PASS  risk classes: migrations"; fi
  for pair in 'money:(payment|billing|invoice|stripe|checkout|pricing)' 'security:(^|/)(auth|security|crypto|permissions?|session)' 'public-api:(openapi|swagger|\.proto$|(^|/)public-api/)'; do
    c=${pair%%:*}; rx=${pair#*:}
    if hit "$rx" && ! marked "$c"; then note "WARN  risk classes: paths look like '$c' but $spec does not mark it; confirm with the human"; fi
  done
}
task_base() {
  for b in main master; do
    if git rev-parse -q --verify "refs/heads/$b" >/dev/null && [ "$branch" != "$b" ]; then git merge-base HEAD "$b" 2>/dev/null && return; fi
  done
  echo HEAD
}
prose() { # agent-facing prose budget: rules that must hold belong in checks, not more text (/eng-prune-prose)
  if [ $rounds_closed = 1 ]; then note "SKIP  prose (rounds closed)"; return; fi
  max=$(sed -n 's/^  max_agents_md_lines: *\([0-9]*\).*/\1/p' "$cfg" 2>/dev/null | head -1); max=${max:-150}
  [ -f AGENTS.md ] || return 0
  n=$(wc -l < AGENTS.md | tr -d ' ')
  if [ "$n" -gt "$max" ]; then note "WARN  prose: AGENTS.md has $n lines (budget $max); run /eng-prune-prose"; fi
}
scope() {
  if [ $rounds_closed = 1 ]; then note "SKIP  scope (rounds closed)"; return; fi
  [ -n "${ENG_ROLE:-}" ] || return 0
  if out=$(.engineering/scope.sh "$ENG_ROLE" ${ENG_SCOPE_BASE:+--base "$ENG_SCOPE_BASE"} ${slug:+--slug "$slug"} 2>&1); then note "PASS  scope: ${out#SCOPE: PASS  }"
  else note "FAIL  scope: $(printf '%s' "$out" | tr '\n' ' ')"; fail=1; fi
}

# ---------- rounds: per-unit round enforcement (spec round-enforcement, call sites 3-5) ----------
rounds_closed=0
rounds_slug=""
primary_wt() {
  p=$(git worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | head -1)
  if [ -n "$p" ] && [ -d "$p/.engineering" ]; then echo "$p"; else echo "$root"; fi
}
ledger_of() { echo "$(primary_wt)/.engineering/work/$1/run.log"; }
has_log() { # candidate, ci?
  if [ "$2" = ci ]; then git cat-file -e "HEAD:.engineering/work/$1/run.log" 2>/dev/null
  else [ -f "$(ledger_of "$1")" ]; fi
}
has_dir() {
  if [ "$2" = ci ]; then git cat-file -e "HEAD:.engineering/work/$1" 2>/dev/null
  else [ -d "$(dirname "$(ledger_of "$1")")" ]; fi
}
resolve_slug() { # branch ci? -> slug or ""
  local b=$1 rem c
  case $b in "$prefix"?*) ;; *) return 1 ;; esac
  rem=${b#"$prefix"}; rem=${rem%%/*}
  c=$rem
  while :; do has_log "$c" "$2" && { echo "$c"; return 0; }; case $c in *-?*) c=${c%-*} ;; *) break ;; esac; done
  c=$rem
  while :; do has_dir "$c" "$2" && { echo "$c"; return 0; }; case $c in *-?*) c=${c%-*} ;; *) break ;; esac; done
  echo ""
}
is_prefix() { # file-or-stdin marker: $1 old file, $2 new file: old is a line prefix of new
  local n; n=$(wc -l < "$1" | tr -d ' ')
  head -n "$n" "$2" | cmp -s - "$1"
}
behind_ledger() { # slug: in a non-primary worktree, is the copy behind the ledger?
  local lg cp_ suf
  [ "$root" != "$(primary_wt)" ] || return 1
  lg=$(ledger_of "$1"); cp_="$root/.engineering/work/$1/run.log"
  [ -f "$lg" ] || return 1
  [ -f "$cp_" ] || cp_=/dev/null
  is_prefix "$cp_" "$lg" || return 0
  suf=$(tail -n +"$(( $(wc -l < "$cp_" | tr -d ' ') + 1 ))" "$lg")
  printf '%s\n' "$suf" | awk -F'\t' '($2=="VERIFY" && $5=="ISSUES") || $2=="CHECK" || $2=="ROUND" || $2=="REPLAN" || $2=="ESCALATE" {f=1} END {exit !f}'
}
rounds_local() {
  local b=$branch u out rc
  [ -d .engineering ] || return 0
  [ -n "$b" ] || return 0
  case $b in "$prefix"?*) ;; *) return 0 ;; esac
  rounds_slug=$(resolve_slug "$b" local)
  if [ -z "$rounds_slug" ]; then note "FAIL  rounds: slug unknown for branch $b: no run log (unit unknown)"; fail=1; rounds_closed=1; return; fi
  if [ ! -x .engineering/round.sh ]; then note "FAIL  rounds: slug $rounds_slug unit unknown: round.sh missing"; fail=1; rounds_closed=1; return; fi
  if behind_ledger "$rounds_slug"; then note "FAIL  rounds: slug $rounds_slug: run log copy is behind the ledger; run .engineering/runlog.sh sync $rounds_slug"; fail=1; rounds_closed=1; return; fi
  if [ ! -f "$(ledger_of "$rounds_slug")" ]; then note "PASS  rounds (no run log yet)"; return; fi
  u=${ENG_UNIT:-task}
  out=$(.engineering/round.sh "$rounds_slug" --gate --unit "$u" 2>&1); rc=$?
  if [ $rc -eq 0 ]; then
    case $out in SKIP*) note "SKIP  rounds: ${out#SKIP  rounds: }" ;; *) note "PASS  rounds" ;; esac
  else
    note "FAIL  ${out:-rounds: slug $rounds_slug unit $u: gate exit $rc}"; fail=1; rounds_closed=1
  fi
}
rounds_ci() {
  [ -d .engineering ] || return 0
  local b=$branch base=${ENG_BASE:-origin/main} out rc rel tmpb tmph
  [ -n "$b" ] || b=${GITHUB_HEAD_REF:-}
  case $b in "$prefix"?*) ;; *) note "SKIP  rounds (not on a ${prefix}<task> branch)"; return 0 ;; esac
  rounds_slug=$(resolve_slug "$b" ci)
  if [ -z "$rounds_slug" ]; then note "FAIL  rounds: slug unknown for branch $b: no run log (unit unknown)"; fail=1; return; fi
  rel=.engineering/work/$rounds_slug/run.log
  if [ ! -x .engineering/round.sh ]; then note "FAIL  rounds: slug $rounds_slug unit unknown: round.sh missing"; fail=1; return; fi
  if ! git cat-file -e "HEAD:$rel" 2>/dev/null; then note "FAIL  rounds: slug $rounds_slug unit unknown: missing run log committed at HEAD"; fail=1; return; fi
  if git cat-file -e "$base:$rel" 2>/dev/null; then
    tmpb=$(mktemp); tmph=$(mktemp)
    git show "$base:$rel" > "$tmpb"; git show "HEAD:$rel" > "$tmph"
    if ! is_prefix "$tmpb" "$tmph"; then note "FAIL  rounds: slug $rounds_slug: run log rewritten: lines removed or changed since base"; fail=1; rm -f "$tmpb" "$tmph"; return; fi
    rm -f "$tmpb" "$tmph"
  fi
  # append-only across history: every commit whose parent has the log must keep it as a line prefix
  if [ $fail -eq 0 ]; then
    for c in $(git rev-list --reverse "$base"..HEAD 2>/dev/null); do
      for pp in $(git rev-parse "$c^@" 2>/dev/null); do
        git cat-file -e "$pp:$rel" 2>/dev/null || continue
        tmpb=$(mktemp); tmph=$(mktemp)
        git show "$pp:$rel" > "$tmpb"
        if git cat-file -e "$c:$rel" 2>/dev/null; then git show "$c:$rel" > "$tmph"; else : > "$tmph"; fi
        if ! is_prefix "$tmpb" "$tmph"; then
          note "FAIL  rounds: slug $rounds_slug: run log rewritten: lines removed or changed in commit $(git rev-parse --short "$c")"; fail=1
        fi
        rm -f "$tmpb" "$tmph"
        [ $fail -eq 0 ] || break
      done
      [ $fail -eq 0 ] || break
    done
    [ $fail -eq 0 ] || return
  fi
  out=$(git show "HEAD:$rel" | .engineering/round.sh "$rounds_slug" --gate --ci --log - 2>&1); rc=$?
  if [ $rc -eq 0 ]; then
    case $out in SKIP*) note "SKIP  rounds: ${out#SKIP  rounds: }" ;; *) note "PASS  rounds" ;; esac
  else
    note "FAIL  ${out:-rounds: slug $rounds_slug: gate exit $rc}"; fail=1
  fi
}
record_check_fail() { # after all steps: a Builder failure is one pending failure on its unit
  [ $rounds_closed = 0 ] && [ $fail -ne 0 ] && [ -n "$rounds_slug" ] || return 0
  case ${ENG_ROLE:-builder} in builder) ;; *) return 0 ;; esac
  [ -x .engineering/runlog.sh ] || return 0
  local steps
  # only the project's own command steps are Builder failures; gates, risk, scope, secrets are not
  steps=$(printf '%s' "$results" | sed -n 's/^FAIL  \(lint\|typecheck\|test\|build\)\(:.*\)\?$/\1/p' | tr '\n' ' ' | sed 's/ $//')
  [ -n "$steps" ] || return 0
  RUNLOG_WRITER=check .engineering/runlog.sh add "$rounds_slug" CHECK FAIL --from eng-builder --unit "${ENG_UNIT:-task}" --note "$steps" >/dev/null 2>&1 || true
}

tmp_diff=$(mktemp); tmp_names=$(mktemp); trap 'rm -f "$tmp_diff" "$tmp_names"' EXIT
working_tree() { { git diff -U0 HEAD; git diff --cached -U0; } > "$tmp_diff" 2>/dev/null; { git diff --name-only HEAD; git diff --cached --name-only; } > "$tmp_names" 2>/dev/null; }

case "$mode" in
  --secrets-only)
    git diff --cached -U0 > "$tmp_diff"; git diff --cached --name-only > "$tmp_names"
    secret_scan "$tmp_diff"; env_files "$tmp_names" ;;
  --fast)
    rounds_local
    run_step lint; run_step typecheck
    working_tree; secret_scan "$tmp_diff"; env_files "$tmp_names"; fix_integrity
    gates; risk_classes "$(task_base)"; prose; scope ;;
  --ci)
    rounds_ci
    run_step lint; run_step typecheck; run_step test; run_step build
    base=${ENG_BASE:-origin/main}
    git diff -U0 "$base"...HEAD > "$tmp_diff" 2>/dev/null; git diff --name-only "$base"...HEAD > "$tmp_names" 2>/dev/null
    secret_scan "$tmp_diff"; env_files "$tmp_names"
    [ -n "$slug" ] || { slug=${GITHUB_HEAD_REF:-}; case $slug in "$prefix"?*) slug=${slug#"$prefix"}; slug=${slug%%/*} ;; *) slug="" ;; esac; }
    risk_classes "$base" ;;
  default)
    rounds_local
    run_step lint; run_step typecheck; run_step test
    working_tree; secret_scan "$tmp_diff"; env_files "$tmp_names"; fix_integrity
    gates; risk_classes "$(task_base)"; prose; scope ;;
  *) echo "usage: check.sh [--fast|--ci|--secrets-only]" >&2; exit 64 ;;
esac

if [ "$mode" = default ] || [ "$mode" = --fast ]; then record_check_fail; fi

echo
echo "---- eng check summary ($mode) ----"
printf '%s' "$results"
if [ $fail -eq 0 ]; then echo "RESULT: PASS"; else echo "RESULT: FAIL"; fi
exit $fail

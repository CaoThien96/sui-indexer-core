#!/usr/bin/env bash
# Best-effort write-scope check: did this role's changes stay inside the files the role may write?
# Usage: .engineering/scope.sh <ba|lead|architect|builder|verifier|release-ops> [--base REF] [--slug SLUG]
#   --base  the SHA from the role's brief (default: merge-base with main/master, else HEAD)
#   --slug  limit task artifacts to .engineering/work/<slug>/
# Compares committed changes since --base, uncommitted changes and untracked files. Prints
# "SCOPE: PASS" or "SCOPE: FAIL" with the files out of scope; exit 1 on FAIL.
# Limits: git does not know who wrote a line. This checks a time window (since --base), so run it
# right after the role finishes and before the next role starts. Tool settings cannot restrict
# roles by path in Grok Build or Claude Code; this check and the verifier catch what slips through.
set -u
role=${1:?usage: scope.sh <role> [--base REF] [--slug SLUG]}; shift
case $role in ba|lead|architect|builder|verifier|release-ops) ;; *) echo "scope.sh: unknown role $role (ba, lead, architect, builder, verifier, release-ops)" >&2; exit 64 ;; esac
base="" slug=""
while [ $# -gt 0 ]; do
  case $1 in --base) base=$2; shift 2 ;; --slug) slug=$2; shift 2 ;; *) echo "scope.sh: unknown option $1" >&2; exit 64 ;; esac
done
root=$(git rev-parse --show-toplevel 2>/dev/null) || { echo "scope.sh: not a git repository" >&2; exit 64; }
cd "$root" || exit 64
if [ -z "$base" ]; then
  for b in main master; do
    if git rev-parse -q --verify "refs/heads/$b" >/dev/null && [ "$(git symbolic-ref --short -q HEAD)" != "$b" ]; then base=$(git merge-base HEAD "$b"); break; fi
  done
  [ -n "$base" ] || base=HEAD
fi
git rev-parse -q --verify "$base^{commit}" >/dev/null || { echo "scope.sh: unknown base $base" >&2; exit 64; }
w='.engineering/work/'"${slug:-*}"
# The BA owns intent.md when it ran (run log has an INTAKE line from eng-ba). The Lead may then only
# carry the file the human approved: if the file no longer matches its approval record, the Lead
# (or anyone) edited it, which also voids the approval, so it is out of scope. With no BA line
# (skip path) the Lead writes the minimal intent itself.
lead_intent_ok() { # path
  case $1 in
    docs/intent.md) key=project; logs=".engineering/work/${slug:-*}/run.log" ;;
    *) key=${1#.engineering/work/}; key=${key%%/*}; logs=".engineering/work/$key/run.log" ;;
  esac
  # shellcheck disable=SC2086  # the log path may hold a glob on purpose
  cat $logs 2>/dev/null | awk -F'\t' '$2=="INTAKE" && $3=="eng-ba" {f=1} END{exit !f}' || return 0
  [ -f "$1" ] || return 1
  # approved by any method (merged on GitHub, eng-approve, or chat when enabled) and unchanged since
  g=.engineering/hooks/guard.py
  if [ -f "$g" ] && command -v python3 >/dev/null 2>&1; then
    if [ "$key" = project ]; then python3 "$g" approval . intent >/dev/null 2>&1 && return 0
    else python3 "$g" approval . intent "$key" >/dev/null 2>&1 && return 0; fi
  fi
  common=$(git rev-parse --git-common-dir 2>/dev/null) || return 1
  case $common in /*) ;; *) common="$root/$common" ;; esac
  rec="$common/eng-approvals/$key.intent"
  [ -f "$rec" ] || return 1
  if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum "$1" | cut -d' ' -f1); else sum=$(shasum -a 256 "$1" | cut -d' ' -f1); fi
  [ "$(sed -n 's/^sha256: //p' "$rec")" = "$sum" ]
}
# shellcheck disable=SC2254  # patterns below are globs on purpose
allowed() { # role path
  case $2 in .engineering/work/*/run.log) [ -z "$slug" ] || case $2 in $w/run.log) return 0 ;; *) return 1 ;; esac; return 0 ;; esac
  case $1 in
    ba) case $2 in $w/intent.md|docs/intent.md) return 0 ;; esac ;;
    lead)
      case $2 in
        $w/intent.md|docs/intent.md) lead_intent_ok "$2"; return ;;  # skip path only; see lead_intent_ok
        $w/plan.md|$w/decisions.tsv|$w/briefs/*|$w/restate.md|$w/verify-report*.md|docs/decisions.tsv|docs/restate.md) return 0 ;;
      esac ;;
    architect) case $2 in $w/spec.md|$w/plan.md|$w/decisions.tsv|$w/simplify.md|docs/spec.md|docs/plan.md|docs/decisions.tsv|docs/prototypes.md) return 0 ;; esac ;;
    verifier) ;;
    release-ops) case $2 in $w/pr.md|$w/watch.md|$w/intent-draft.md) return 0 ;; esac ;;
    builder)
      case $2 in
        .engineering/autonomy.yaml|.engineering/project.yaml|.engineering/incidents.log|.engineering/state/*|.engineering/hooks/*) return 1 ;;
        .engineering/check.sh|.engineering/round.sh|.engineering/runlog.sh|.engineering/scope.sh|.engineering/watch.sh|.engineering/autonomy.sh) return 1 ;;
        .cursor/hooks.json|.claude/settings.json|.claude/settings.local.json|.git/*) return 1 ;;
        .engineering/work/*/restate.md|.engineering/work/*/verify-report*.md|docs/restate.md|.engineering/approvals.log|.engineering/chat-approve.sh|.github/workflows/*|.github/CODEOWNERS) return 1 ;;
        .engineering/work/*/intent.md|.engineering/work/*/spec.md|.engineering/work/*/simplify.md|.engineering/work/*/pr.md|.engineering/work/*/watch.md|.engineering/work/*/briefs/*) return 1 ;;
        docs/intent.md|docs/spec.md|docs/plan.md) return 1 ;;
        .engineering/work/*) [ -z "$slug" ] && return 0; case $2 in $w/*) return 0 ;; esac; return 1 ;;
        *) return 0 ;;
      esac ;;
    *) echo "scope.sh: unknown role $1 (ba, lead, architect, builder, verifier, release-ops)" >&2; exit 64 ;;
  esac
  return 1
}
files=$( { git diff --name-only "$base"; git diff --name-only --cached "$base"; git ls-files --others --exclude-standard; } 2>/dev/null | sort -u)
bad=""
while IFS= read -r f; do
  [ -n "$f" ] || continue
  allowed "$role" "$f" || bad="$bad  $f"$'\n'
done <<< "$files"
n=$(printf '%s\n' "$files" | grep -c .)
if [ -n "$bad" ]; then
  echo "SCOPE: FAIL  $role changed files outside its scope since ${base:0:12}:"
  printf '%s' "$bad"
  exit 1
fi
echo "SCOPE: PASS  $role, $n changed file(s) since ${base:0:12}, all in scope"

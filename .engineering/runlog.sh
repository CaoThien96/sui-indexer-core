#!/usr/bin/env bash
# Append-only run log per task, standard briefs, resume, incidents and stats.
# Log: .engineering/work/<slug>/run.log (TSV, committed with the task). Agents never edit it by hand;
# the guard blocks direct writes. Every line comes from this script.
#
# Usage:
#   runlog.sh add <slug> <NODE> <STATUS> [--from R] [--to R] [--sha S] [--artifact P] [--note T]
#   runlog.sh brief <slug> --node N --from R --to R --input "paths" --done "check" [--note T]
#        writes .engineering/work/<slug>/briefs/NN-<NODE>.md with the six-field header and logs it
#   runlog.sh resume <slug>        where the task stands and the next step, after a lost context
#   runlog.sh incident <slug> <note>   a defect found after merge: logged, and autonomy drops to L0
#   runlog.sh stats [--since DATE]     numbers from the logs only, plus what they allow
# INTAKE: eng-ba logs `INTAKE done --from eng-ba --to eng-lead` when intent.md is ready; the skip path logs `INTAKE skipped --from human --to eng-lead --note "<why>"`.
# NODE: INTAKE INTENT H1 DESIGN H2 BUILD SIMPLIFY VERIFY REPLAN PR H3 MERGE WATCH INCIDENT ESCALATE LEARN NOTE BRIEF
# VERIFY status: PASS | ISSUES | BLOCKED. MERGE status: human | auto.
set -u
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cfg="$root/.engineering/project.yaml"
nodes=" INTAKE INTENT H1 DESIGN H2 BUILD SIMPLIFY VERIFY REPLAN PR H3 MERGE WATCH INCIDENT ESCALATE LEARN NOTE BRIEF "
die() { echo "runlog.sh: $*" >&2; exit 64; }
slug_ok() { case "$1" in ""|*[!A-Za-z0-9._-]*) die "task slug may use letters, digits, . _ - only";; esac; }
clean() { printf '%s' "$1" | tr '\t\n\r' '   '; }
project() { v=$(sed -n 's/^name: *//p' "$cfg" 2>/dev/null | head -1); echo "${v:-$(basename "$root")}"; }
logfile() { echo "$root/.engineering/work/$1/run.log"; }
ensure() { # slug
  d="$root/.engineering/work/$1"; mkdir -p "$d"; l=$(logfile "$1")
  if [ ! -f "$l" ]; then
    printf '# run-log v1\trun_id=%s-%s\tproject=%s\n' "$1" "$(date +%Y%m%d)" "$(project)" > "$l"
    printf 'ts\tnode\tfrom\tto\tstatus\tround\tsha\tartifact\tnote\n' >> "$l"
  fi
}
run_id() { sed -n '1s/.*run_id=\([^[:space:]]*\).*/\1/p' "$(logfile "$1")"; }
round_now() { s="$root/.engineering/state/$1.rounds"; [ -f "$s" ] || { echo 0; return; }
  if grep -q '^[0-9]*$' "$s"; then cat "$s"; else sed -n 's/^n=//p' "$s" | head -1; fi; }

add() { # slug node status [opts]
  slug=$1 node=$2 status=$3; shift 3
  slug_ok "$slug"
  case "$nodes" in *" $node "*) ;; *) die "unknown node $node (use one of:$nodes)";; esac
  case "$status" in ""|*[!A-Za-z0-9_-]*) die "status is one word (PASS, ISSUES, BLOCKED, done, start, human, auto...)";; esac
  from="" to="" sha="" art="" note=""
  while [ $# -gt 0 ]; do
    case $1 in
      --from) from=$2; shift 2 ;; --to) to=$2; shift 2 ;; --sha) sha=$2; shift 2 ;;
      --artifact) art=$2; shift 2 ;; --note) note=$2; shift 2 ;; *) die "unknown option $1" ;;
    esac
  done
  [ -n "$sha" ] || sha=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || echo none)
  ensure "$slug"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date +%Y-%m-%dT%H:%M:%S%z)" "$node" "$(clean "$from")" "$(clean "$to")" \
    "$status" "$(round_now "$slug")" "$(clean "$sha")" "$(clean "$art")" "$(clean "$note")" >> "$(logfile "$slug")"
  echo "logged $slug $node $status"
}

brief() {
  slug=$1; shift; slug_ok "$slug"
  node="" from="" to="" input="" done_when="" note=""
  while [ $# -gt 0 ]; do
    case $1 in
      --node) node=$2; shift 2 ;; --from) from=$2; shift 2 ;; --to) to=$2; shift 2 ;;
      --input) input=$2; shift 2 ;; --done) done_when=$2; shift 2 ;; --note) note=$2; shift 2 ;;
      *) die "unknown option $1" ;;
    esac
  done
  for v in node from to input done_when; do eval "[ -n \"\${$v}\" ]" || die "brief needs --${v%_when}"; done
  case "$nodes" in *" $node "*) ;; *) die "unknown node $node";; esac
  ensure "$slug"
  d="$root/.engineering/work/$slug/briefs"; mkdir -p "$d"
  n=$(find "$d" -name '*.md' | wc -l | tr -d ' '); n=$(printf '%02d' $((n + 1)))
  out="$d/$n-$node.md"
  base=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || echo none)
  rounds=$("$root/.engineering/round.sh" "$slug" --status 2>/dev/null || echo "$slug: 0 fix rounds")
  {
    echo "PROJECT_ID: $(project)"
    echo "RUN_ID: $(run_id "$slug")"
    echo "NODE: $node"
    echo "FROM → TO: $from → $to"
    echo "INPUT: $input"
    echo "DONE WHEN: $done_when"
    echo
    echo "Base SHA: $base (scope check: .engineering/scope.sh <role> --base $base --slug $slug)"
    echo "Rounds: $rounds"
    echo "Branch: $(sed -n 's/^  branch_prefix: *//p' "$cfg" 2>/dev/null | head -1 | tr -d '"')${slug:+$slug}"
    [ -n "$note" ] && { echo; echo "$note"; }
    echo
    echo "Start fresh: read the INPUT files, not a previous chat. Reply first line:"
    echo "$(project) | $(run_id "$slug") | $node | PASS | ISSUES | BLOCKED"
  } > "$out"
  add "$slug" BRIEF sent --from "$from" --to "$to" --artifact "${out#"$root"/}" --note "$node" >/dev/null
  cat "$out"
  echo "(brief saved: ${out#"$root"/})"
}

resume() {
  slug=$1; slug_ok "$slug"; l=$(logfile "$slug")
  [ -f "$l" ] || die "no run log for $slug ($l)"
  echo "Task $slug  run $(run_id "$slug")  project $(project)"
  echo "Last entries:"
  grep -v '^#' "$l" | tail -n +2 | tail -8 | awk -F'\t' '{printf "  %s  %-8s %-9s %s->%s  sha %s  %s %s\n", $1, $2, $5, $3, $4, $7, $8, $9}'
  last=$(grep -v '^#' "$l" | tail -n +2 | grep -v $'\tBRIEF\t' | tail -1)
  node=$(printf '%s' "$last" | cut -f2); status=$(printf '%s' "$last" | cut -f5)
  lb=$(find "$root/.engineering/work/$slug/briefs" -name '*.md' 2>/dev/null | sort | tail -1)
  [ -n "$lb" ] && echo "Last brief: ${lb#"$root"/}"
  [ -x "$root/.engineering/round.sh" ] && echo "Rounds: $("$root/.engineering/round.sh" "$slug" --status)"
  case "$node:$status" in
    INTAKE:start) next="INTAKE: eng-ba is still clarifying the request with the human; wait for intent.md" ;;
    INTAKE:skipped) next="INTENT: eng-lead writes the minimal intent.md (skip path), logs INTENT done, then H1" ;;
    INTAKE:*|INTENT:*) next="H1: the human approves intent.md (eng-approve intent $slug), then DESIGN" ;;
    H1:*) next="DESIGN: brief eng-architect (spec.md, plan.md); H2 if a risk class is marked" ;;
    DESIGN:*|H2:*) next="BUILD: brief eng-builder for the next unit in plan.md" ;;
    BUILD:*) next="SIMPLIFY: eng-architect reviews the diff into simplify.md, then a fresh eng-builder applies it" ;;
    SIMPLIFY:*) next="VERIFY: brief eng-verifier at the code-ready SHA" ;;
    VERIFY:PASS) next="PR: brief eng-release-ops to write pr.md and open the PR" ;;
    VERIFY:*) next="round.sh $slug, then BUILD again with the verifier report (or REPLAN/ESCALATE if it says so)" ;;
    REPLAN:start) next="eng-architect attacks the premise and rewrites plan.md, then round.sh $slug --replanned" ;;
    REPLAN:*) next="BUILD from the new plan" ;;
    PR:*|H3:*) next="merge: the human (L0) or eng-release-ops if the guard allows it at the project's level" ;;
    MERGE:*) next="WATCH: .engineering/watch.sh $slug" ;;
    WATCH:fail) next="decide: incident (runlog.sh incident $slug ...) or flaky; draft intent.md for a fix" ;;
    WATCH:*) next="done; close the task" ;;
    ESCALATE:*|INCIDENT:*) next="the human decides" ;;
    *) next="read the last brief and artifacts" ;;
  esac
  echo "Next: $next"
}

incident() {
  slug=$1; shift; slug_ok "$slug"; note=${*:-}
  [ -n "$note" ] || die "incident needs a note: what broke, evidence"
  add "$slug" INCIDENT open --note "$note" >/dev/null
  c=$(git -C "$root" rev-parse --git-common-dir 2>/dev/null) || die "not a git repository"
  case $c in /*) ;; *) c="$root/$c" ;; esac
  printf '%s\t%s\t%s\n' "$(date +%Y-%m-%dT%H:%M:%S%z)" "$slug" "$(clean "$note")" >> "$c/eng-incidents.log"
  echo "incident logged for $slug. Autonomy is now L0 for every merge until the human sets the level again (eng-autonomy set)."
}

stats() {
  since=""
  [ "${1:-}" = --since ] && since=${2:-}
  auto=$(git -C "$root" show main:.engineering/autonomy.yaml 2>/dev/null || git -C "$root" show master:.engineering/autonomy.yaml 2>/dev/null || cat "$root/.engineering/autonomy.yaml" 2>/dev/null)
  av() { v=$(printf '%s\n' "$auto" | sed -n "s/^$1: *\([^ #]*\).*/\1/p" | head -1); echo "${v:-$2}"; }
  [ -n "$since" ] || since=$(av since "")
  level=$(av level L0)
  logs=()
  while IFS= read -r f; do logs+=("$f"); done < <(find "$root/.engineering/work" -name run.log 2>/dev/null | sort)
  res="0 0 0 0 0 0 0 0"
  [ ${#logs[@]} -eq 0 ] || res=$(awk -F'\t' -v since="$since" '
    FNR==1 { if (seen) flush(); seen=1; first=""; issues=0; rep=0; esc=0; merged=0; autom=0; inc=0; v=0 }
    /^#/ || $1=="ts" { next }
    since != "" && substr($1,1,length(since)) < since { next }
    $2=="VERIFY" { v=1; if (first=="") first=$5; if ($5=="ISSUES") issues++ }
    $2=="REPLAN" && $5=="start" { rep++ }
    $2=="ESCALATE" { esc++ }
    $2=="MERGE" { merged=1; if ($5=="auto") autom++ }
    $2=="INCIDENT" && merged { inc++ }
    function flush() { if (v) { T++; if (first=="PASS") FP++; I+=issues } R+=rep; E+=esc; M+=merged; A+=autom; N+=inc }
    END { if (seen) flush(); printf "%d %d %d %d %d %d %d %d\n", T, FP, I, R, E, M, A, N }' "${logs[@]}")
  read -r T FP I R E M A N <<< "$res"
  pct=0; avg="0.0"
  if [ "$T" -gt 0 ]; then pct=$((FP * 100 / T)); avg=$(awk -v i="$I" -v t="$T" 'BEGIN{printf "%.1f", i/t}'); fi
  echo "Run-log stats${since:+ since $since} (computed from ${#logs[@]} run logs, nothing estimated)"
  echo "  tasks verified:            $T"
  echo "  PASS on first verify:      $FP ($pct%)"
  echo "  fix rounds (verify ISSUES): $I (avg $avg per task)"
  echo "  re-plans:                  $R"
  echo "  escalations:               $E"
  echo "  merged:                    $M (auto: $A)"
  echo "  incidents after merge:     $N"
  cur=${level#L}; case $cur in [0-3]) ;; *) cur=0 ;; esac
  if [ "$cur" -ge 3 ]; then echo "Level: $level (highest). Nothing to recommend."; return 0; fi
  nx=$((cur + 1))
  dflt_tasks=(0 10 25 50); dflt_fp=(0 70 80 90)
  mt=$(av "promote_l${nx}_min_tasks" "${dflt_tasks[$nx]}"); mf=$(av "promote_l${nx}_min_first_pass" "${dflt_fp[$nx]}"); mi=$(av "promote_l${nx}_max_incidents" 0)
  ok=1
  ck() { if [ "$1" = yes ]; then echo "  [met]     $2"; else echo "  [not met] $2"; ok=0; fi; }
  echo "Promotion check $level -> L$nx (thresholds from autonomy.yaml; the human decides):"
  ck "$([ "$T" -ge "$mt" ] && echo yes)" "at least $mt verified tasks (have $T)"
  ck "$([ "$pct" -ge "$mf" ] && echo yes)" "first-verify PASS rate at least $mf% (have $pct%)"
  ck "$([ "$N" -le "$mi" ] && echo yes)" "at most $mi incidents after merge (have $N)"
  if [ $ok -eq 1 ]; then echo "Data supports L$nx. To raise it: eng-autonomy set L$nx (human only), commit on main."
  else echo "Stay at $level."; fi
}

cmd=${1:-}; [ $# -gt 0 ] && shift
case $cmd in
  add) [ $# -ge 3 ] || die "usage: runlog.sh add <slug> <NODE> <STATUS> [options]"; add "$@" ;;
  brief) [ $# -ge 1 ] || die "usage: runlog.sh brief <slug> --node N --from R --to R --input P --done C"; brief "$@" ;;
  resume) [ $# -ge 1 ] || die "usage: runlog.sh resume <slug>"; resume "$1" ;;
  incident) [ $# -ge 1 ] || die "usage: runlog.sh incident <slug> <note>"; incident "$@" ;;
  stats) stats "$@" ;;
  *) sed -n '2,17p' "$0"; exit 64 ;;
esac

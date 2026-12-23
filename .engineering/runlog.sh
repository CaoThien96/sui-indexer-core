#!/usr/bin/env bash
# Append-only run log per task, standard briefs, resume, incidents and stats.
# Log: .engineering/work/<slug>/run.log (TSV, committed with the task). Agents never edit it by hand;
# the guard blocks direct writes. Every line comes from this script.
#
# Usage:
#   runlog.sh add <slug> <NODE> <STATUS> [--unit U] [--from R] [--to R] [--sha S] [--artifact P] [--note T]
#   runlog.sh brief <slug> --node N [--unit U] --from R --to R --input "paths" --done "check" [--note T]
#        writes .engineering/work/<slug>/briefs/NN-<NODE>.md with the six-field header and logs it
#   runlog.sh resume <slug>        where the task stands and the next step, after a lost context
#   runlog.sh incident <slug> <note>   a defect found after merge: logged, and autonomy drops to L0
#   runlog.sh revert <slug> <sha|PR> [note]   a merged change of this task was reverted (counts in stats)
#   runlog.sh stats [--since DATE]     numbers from the logs only, plus what they allow
#   runlog.sh catchup [--since TS]     morning summary after unattended runs: what moved, what needs the human
#   runlog.sh path <slug>          the ledger: <primary worktree>/.engineering/work/<slug>/run.log
#   runlog.sh sync <slug>          copy the ledger over this worktree's copy (refused, exit 64, if it diverged)
# Unit: --unit, else ENG_UNIT, else "task". v2 logs: column 6 is <unit>:<n> on unit-scoped lines, - on task-level lines.
# INTAKE: eng-ba logs `INTAKE done --from eng-ba --to eng-lead` when intent.md is ready; the skip path logs `INTAKE skipped --from human --to eng-lead --note "<why>"`.
# NODE: INTAKE INTENT H1 RESTATE DESIGN H2 BUILD SIMPLIFY VERIFY REPLAN PR H3 MERGE WATCH INCIDENT REVERT ESCALATE LEARN NOTE BRIEF
# VERIFY status: PASS | ISSUES | BLOCKED. VERIFY PASS needs --artifact: the runtime evidence report (a file).
# MERGE status: human | auto.
set -u
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cfg="$root/.engineering/project.yaml"
nodes=" INTAKE INTENT H1 RESTATE DESIGN H2 BUILD SIMPLIFY VERIFY REPLAN PR H3 MERGE WATCH INCIDENT REVERT ESCALATE LEARN NOTE BRIEF ROUND CHECK "
die() { echo "runlog.sh: $*" >&2; exit 64; }
slug_ok() { case "$1" in ""|*[!A-Za-z0-9._-]*) die "task slug may use letters, digits, . _ - only";; esac; }
clean() { printf '%s' "$1" | tr '\t\n\r' '   '; }
project() { v=$(sed -n 's/^name: *//p' "$cfg" 2>/dev/null | head -1); echo "${v:-$(basename "$root")}"; }
primary() { # the primary worktree holds the ledger; fall back to this root when it has no .engineering/ (bare clones)
  p=$(git -C "$root" worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | head -1)
  if [ -n "$p" ] && [ -d "$p/.engineering" ]; then echo "$p"; else echo "$root"; fi
}
logfile() { echo "$(primary)/.engineering/work/$1/run.log"; }
unit_of() { # explicit unit, else ENG_UNIT, else task; invalid -> exit 64 naming the value
  u=$1; [ -n "$u" ] || u=${ENG_UNIT:-}; [ -n "$u" ] || u=task
  [[ $u =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,23}$ ]] || die "invalid unit '$u' (letters, digits, . _ -; 1-24 chars)"
  echo "$u"
}
scoped() { # node status note: unit-scoped line?
  case $1 in BUILD|VERIFY|CHECK|ROUND|REPLAN|ESCALATE) return 0;; BRIEF) case $3 in BUILD|VERIFY) return 0;; esac;; esac
  return 1
}
cutover_if_needed() { # slug node status note: first unit-scoped write to a v1 log without cutover
  l=$(logfile "$1"); [ -f "$l" ] || return 0
  head -1 "$l" | grep -q '^# run-log v1' || return 0
  scoped "$2" "$3" "$4" || return 0
  "$root/.engineering/round.sh" "$1" --cutover || exit 64
}
gate_build() { # slug unit: refuse BUILD work while the unit has an uncounted failure
  [ -x "$root/.engineering/round.sh" ] || return 0
  msg=$("$root/.engineering/round.sh" "$1" --gate --unit "$2" 2>&1 >/dev/null); rc=$?
  if [ $rc -eq 6 ]; then printf '%s\n' "$msg" >&2; exit 6; fi
  [ $rc -eq 0 ] || { printf '%s\n' "$msg" >&2; exit $rc; }
}
ensure() { # slug
  l=$(logfile "$1"); d=$(dirname "$l"); mkdir -p "$d"
  if [ ! -f "$l" ]; then
    printf '# run-log v2\trun_id=%s-%s\tproject=%s\n' "$1" "$(date +%Y%m%d)" "$(project)" > "$l"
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
  from="" to="" sha="" art="" note="" unit=""
  while [ $# -gt 0 ]; do
    case $1 in
      --from) from=$2; shift 2 ;; --to) to=$2; shift 2 ;; --sha) sha=$2; shift 2 ;;
      --artifact) art=$2; shift 2 ;; --note) note=$2; shift 2 ;; --unit) [ $# -ge 2 ] || die "--unit needs a value"; unit=$2; shift 2 ;;
      *) die "unknown option $1" ;;
    esac
  done
  unit=$(unit_of "$unit") || exit 64
  case $node in
    ROUND) [ "${RUNLOG_WRITER:-}" = round ] || die "ROUND lines are written only by round.sh (run round.sh $slug --unit $unit)" ;;
    CHECK) [ "${RUNLOG_WRITER:-}" = check ] || die "CHECK lines are written only by check.sh" ;;
  esac
  [ -n "$sha" ] || sha=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || echo none)
  if [ "$node:$status" = VERIFY:PASS ]; then  # done means runtime evidence, not a diff
    [ -n "$art" ] || die "VERIFY PASS needs --artifact <evidence report>: what ran, at which SHA, its output and evidence paths"
    [ -f "$root/$art" ] || [ -f "$art" ] || die "VERIFY PASS evidence $art not found"
  fi
  ensure "$slug"
  [ "$node" = BUILD ] && gate_build "$slug" "$unit"
  cutover_if_needed "$slug" "$node" "$status" "$note"
  c6=$("$root/.engineering/round.sh" "$slug" --col6 "$node" "$status" "$note" --unit "$unit" 2>/dev/null) || c6=$(round_now "$slug")
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date +%Y-%m-%dT%H:%M:%S%z)" "$node" "$(clean "$from")" "$(clean "$to")" \
    "$status" "$c6" "$(clean "$sha")" "$(clean "$art")" "$(clean "$note")" >> "$(logfile "$slug")"
  echo "logged $slug $node $status"
}

brief() {
  slug=$1; shift; slug_ok "$slug"
  node="" from="" to="" input="" done_when="" note="" unit="" uset=0
  while [ $# -gt 0 ]; do
    case $1 in
      --node) node=$2; shift 2 ;; --from) from=$2; shift 2 ;; --to) to=$2; shift 2 ;;
      --input) input=$2; shift 2 ;; --done) done_when=$2; shift 2 ;; --note) note=$2; shift 2 ;;
      --unit) [ $# -ge 2 ] || die "--unit needs a value"; unit=$2; uset=1; shift 2 ;;
      *) die "unknown option $1" ;;
    esac
  done
  for v in node from to input done_when; do eval "[ -n \"\${$v}\" ]" || die "brief needs --${v%_when}"; done
  case "$nodes" in *" $node "*) ;; *) die "unknown node $node";; esac
  case $node in ROUND|CHECK) die "$node lines are written only by round.sh or check.sh";; esac
  unit=$(unit_of "$unit") || exit 64; [ "$unit" != task ] && uset=1
  ensure "$slug"
  [ "$node" = BUILD ] && gate_build "$slug" "$unit"
  d="$(dirname "$(logfile "$slug")")/briefs"; mkdir -p "$d"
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
    if [ $uset = 1 ]; then
      echo "Unit: $unit"
      echo "Check: ENG_ROLE=builder ENG_UNIT=$unit .engineering/check.sh"
    fi
    echo "Branch: $(sed -n 's/^  branch_prefix: *//p' "$cfg" 2>/dev/null | head -1 | tr -d '"')${slug:+$slug}"
    [ -n "$note" ] && { echo; echo "$note"; }
    echo
    echo "Start fresh: read the INPUT files, not a previous chat. Reply first line:"
    echo "$(project) | $(run_id "$slug") | $node | PASS | ISSUES | BLOCKED"
  } > "$out"
  add "$slug" BRIEF sent --from "$from" --to "$to" --artifact "${out#"$root"/}" --note "$node" --unit "$unit" >/dev/null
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
    INTAKE:*|INTENT:*) next="H1: the human approves intent.md: merges the intent-only PR on GitHub (default), or eng-approve intent $slug in a terminal; check with guard.py approval . intent $slug, then RESTATE" ;;
    H1:*) next="RESTATE: write restate.md (the goal in your own words, done check, what you will not do); the human confirms in chat, then DESIGN" ;;
    RESTATE:*) next="DESIGN: brief eng-architect (spec.md, plan.md); H2 if a risk class is marked" ;;
    DESIGN:*|H2:*) next="BUILD: brief eng-builder for the next unit in plan.md" ;;
    BUILD:*) next="SIMPLIFY: eng-architect reviews the diff into simplify.md, then a fresh eng-builder applies it" ;;
    SIMPLIFY:*) next="VERIFY: brief eng-verifier at the code-ready SHA" ;;
    VERIFY:PASS) next="PR: brief eng-release-ops to write pr.md and open the PR" ;;
    VERIFY:*) next="round.sh $slug, then BUILD again with the verifier report (or REPLAN/ESCALATE if it says so)" ;;
    REPLAN:start) next="eng-architect attacks the premise and rewrites plan.md, then round.sh $slug --replanned" ;;
    REPLAN:*) next="BUILD from the new plan" ;;
    PR:*|H3:*) next="merge: the human (L0) or eng-release-ops if the guard allows it at the project's level" ;;
    MERGE:*) next="WATCH: .engineering/watch.sh $slug" ;;
    REVERT:*) next="LEARN: find why it shipped broken and turn it into a check (/eng-correct), then a new intent for the fix" ;;
    WATCH:fail) next="decide: incident (runlog.sh incident $slug ...) or flaky; draft intent.md for a fix" ;;
    WATCH:*) next="done; close the task" ;;
    ESCALATE:*|INCIDENT:*) next="the human decides" ;;
    *) next="read the last brief and artifacts" ;;
  esac
  echo "Next: $next"
}

sync() { # slug: copy the ledger over this worktree's copy only if the copy is a prefix of the ledger
  slug=$1; slug_ok "$slug"
  l=$(logfile "$slug"); c="$root/.engineering/work/$slug/run.log"
  [ -f "$l" ] || die "no ledger for $slug ($l)"
  [ "$l" -ef "$c" ] && { echo "sync $slug: this is the ledger"; return 0; }
  if [ -f "$c" ]; then
    n=$(wc -l < "$c" | tr -d ' ')
    if ! head -n "$n" "$l" | cmp -s - "$c"; then die "sync $slug: this worktree's run log diverged from the ledger; a human decides"; fi
  fi
  mkdir -p "$(dirname "$c")"; cp "$l" "$c"; echo "sync $slug: copied the ledger into this worktree"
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

revert() {
  slug=$1; what=${2:-}; shift; [ $# -gt 0 ] && shift; slug_ok "$slug"
  [ -n "$what" ] || die "revert needs the reverted SHA or PR: runlog.sh revert <slug> <sha|PR> [note]"
  add "$slug" REVERT "done" --artifact "$what" --note "${*:-reverted after merge}" >/dev/null
  echo "revert logged for $slug ($what). It counts against promotion in runlog.sh stats; turn the cause into a check (/eng-correct)."
}

catchup() {
  since=""
  [ "${1:-}" = --since ] && since=${2:-}
  if [ -z "$since" ]; then
    since=$(date -d '-24 hours' +%Y-%m-%dT%H:%M 2>/dev/null || date -v-24H +%Y-%m-%dT%H:%M 2>/dev/null || date +%Y-%m-%d)
  fi
  echo "Catch-up since $since (from run logs and git only; nothing estimated)"
  logs=()
  while IFS= read -r f; do logs+=("$f"); done < <(find "$root/.engineering/work" -name run.log 2>/dev/null | sort)
  if [ ${#logs[@]} -eq 0 ]; then echo "  no run logs"; else
  awk -F'	' -v since="$since" '
    FNR==1 { split(FILENAME, p, "/"); slug=p[length(p)-1]; order[++n]=slug }
    /^#/ || $1=="ts" { next }
    $2=="BRIEF" { next }
    { last[slug]=$2 ":" $5; lastart[slug]=$8 }
    substr($1,1,length(since)) >= since { moved[slug]++; if ($2=="VERIFY") v[slug]=$5 "@" $7; if ($2=="PR") pr[slug]=$8;
      if ($2=="MERGE") M++; if ($2=="REVERT") R++; if ($2=="INCIDENT") I++; if ($2=="ESCALATE") E++ }
    END {
      print "Tasks that moved:"
      for (i=1;i<=n;i++) { s=order[i]; if (moved[s]) printf "  %-24s %d entries, now %s%s%s\n", s, moved[s], last[s], (v[s]? ", last verify " v[s] : ""), (pr[s]? ", PR " pr[s] : "") }
      print "Needs you:"
      need=0
      for (i=1;i<=n;i++) { s=order[i]; split(last[s], ls, ":"); w=""
        if (ls[1]=="INTAKE" && ls[2]!="start" || ls[1]=="INTENT") w="approve the intent (merge its intent-only PR on GitHub)"
        else if (ls[1]=="RESTATE") w="confirm the restatement in chat"
        else if (ls[1]=="ESCALATE") w="escalated: read the run log and decide"
        else if (ls[1]=="PR" || ls[1]=="H3") w="review and merge the PR " lastart[s]
        else if (ls[1]=="INCIDENT") w="incident open: decide rollback or fix"
        else if (ls[1]=="VERIFY" && ls[2]=="BLOCKED") w="verifier blocked: unblock it"
        if (w!="") { printf "  %-24s %s\n", s, w; need++ } }
      if (!need) print "  nothing"
      printf "Totals since: merged %d, reverted %d, incidents %d, escalations %d\n", M, R, I, E }' "${logs[@]}"
  fi
  mainref=""; for b in origin/main main origin/master master; do git -C "$root" rev-parse -q --verify "$b" >/dev/null && { mainref=$b; break; }; done
  if [ -n "$mainref" ]; then
    echo "Commits on $mainref since: $(git -C "$root" log "$mainref" --since="$since" --oneline 2>/dev/null | wc -l | tr -d ' ') (reverts: $(git -C "$root" log "$mainref" --since="$since" --oneline --grep='^Revert ' --grep='This reverts commit' 2>/dev/null | wc -l | tr -d ' '))"
  fi
}

stats() {
  since=""
  [ "${1:-}" = --since ] && since=${2:-}
  auto=$(git -C "$root" show main:.engineering/autonomy.yaml 2>/dev/null || git -C "$root" show origin/main:.engineering/autonomy.yaml 2>/dev/null || git -C "$root" show master:.engineering/autonomy.yaml 2>/dev/null || cat "$root/.engineering/autonomy.yaml" 2>/dev/null)
  av() { v=$(printf '%s\n' "$auto" | sed -n "s/^$1: *\([^ #]*\).*/\1/p" | head -1); echo "${v:-$2}"; }
  [ -n "$since" ] || since=$(av since "")
  level=$(av level L0)
  logs=()
  while IFS= read -r f; do logs+=("$f"); done < <(find "$root/.engineering/work" -name run.log 2>/dev/null | sort)
  res="0 0 0 0 0 0 0 0 0"
  [ ${#logs[@]} -eq 0 ] || res=$(awk -F'\t' -v since="$since" '
    FNR==1 { if (seen) flush(); seen=1; first=""; issues=0; rep=0; esc=0; merged=0; autom=0; inc=0; v=0; rv=0 }
    /^#/ || $1=="ts" { next }
    since != "" && substr($1,1,length(since)) < since { next }
    $2=="VERIFY" { v=1; if (first=="") first=$5; if ($5=="ISSUES") issues++ }
    $2=="REPLAN" && $5=="start" { rep++ }
    $2=="ESCALATE" { esc++ }
    $2=="MERGE" { merged=1; if ($5=="auto") autom++ }
    $2=="INCIDENT" && merged { inc++ }
    $2=="REVERT" { rv++ }
    function flush() { if (v) { T++; if (first=="PASS") FP++; I+=issues } R+=rep; E+=esc; M+=merged; A+=autom; N+=inc; RV+=rv }
    END { if (seen) flush(); printf "%d %d %d %d %d %d %d %d %d\n", T, FP, I, R, E, M, A, N, RV }' "${logs[@]}")
  read -r T FP I R E M A N RV <<< "$res"
  rpct=0; [ "$M" -gt 0 ] && rpct=$((RV * 100 / M))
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
  echo "  reverted after merge:      $RV ($rpct% of merged)"
  gr=$(git -C "$root" log main ${since:+--since="$since"} --oneline --grep='^Revert ' --grep='This reverts commit' 2>/dev/null | wc -l | tr -d ' ')
  [ "${gr:-0}" -le "$RV" ] || echo "  note: git log on main shows $gr revert commit(s); log each with runlog.sh revert <slug> <sha> so stats count it"
  cur=${level#L}; case $cur in [0-3]) ;; *) cur=0 ;; esac
  if [ "$cur" -ge 3 ]; then echo "Level: $level (highest). Nothing to recommend."; return 0; fi
  nx=$((cur + 1))
  dflt_tasks=(0 10 25 50); dflt_fp=(0 70 80 90); dflt_rv=(0 10 5 2)
  mt=$(av "promote_l${nx}_min_tasks" "${dflt_tasks[$nx]}"); mf=$(av "promote_l${nx}_min_first_pass" "${dflt_fp[$nx]}"); mi=$(av "promote_l${nx}_max_incidents" 0)
  mr=$(av "promote_l${nx}_max_revert_pct" "${dflt_rv[$nx]}")
  ok=1
  ck() { if [ "$1" = yes ]; then echo "  [met]     $2"; else echo "  [not met] $2"; ok=0; fi; }
  echo "Promotion check $level -> L$nx (thresholds from autonomy.yaml; the human decides):"
  ck "$([ "$T" -ge "$mt" ] && echo yes)" "at least $mt verified tasks (have $T)"
  ck "$([ "$pct" -ge "$mf" ] && echo yes)" "first-verify PASS rate at least $mf% (have $pct%)"
  ck "$([ "$N" -le "$mi" ] && echo yes)" "at most $mi incidents after merge (have $N)"
  ck "$([ "$rpct" -le "$mr" ] && echo yes)" "revert rate at most $mr% of merged (have $rpct%)"
  if [ $ok -eq 1 ]; then echo "Data supports L$nx. To raise it: eng-autonomy set L$nx (human only), commit on main."
  else echo "Stay at $level."; fi
}

cmd=${1:-}; [ $# -gt 0 ] && shift
case $cmd in
  add) [ $# -ge 3 ] || die "usage: runlog.sh add <slug> <NODE> <STATUS> [options]"; add "$@" ;;
  brief) [ $# -ge 1 ] || die "usage: runlog.sh brief <slug> --node N --from R --to R --input P --done C"; brief "$@" ;;
  resume) [ $# -ge 1 ] || die "usage: runlog.sh resume <slug>"; resume "$1" ;;
  path) [ $# -ge 1 ] || die "usage: runlog.sh path <slug>"; slug_ok "$1"; logfile "$1" ;;
  sync) [ $# -ge 1 ] || die "usage: runlog.sh sync <slug>"; sync "$1" ;;
  incident) [ $# -ge 1 ] || die "usage: runlog.sh incident <slug> <note>"; incident "$@" ;;
  revert) [ $# -ge 2 ] || die "usage: runlog.sh revert <slug> <sha|PR> [note]"; revert "$@" ;;
  catchup) catchup "$@" ;;
  stats) stats "$@" ;;
  *) sed -n '2,20p' "$0"; exit 64 ;;
esac

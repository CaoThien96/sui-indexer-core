#!/usr/bin/env bash
# Count fix rounds per unit of a task, force one re-plan, then escalate. A script counts, not the model.
# Usage: .engineering/round.sh <task-slug> [--unit U] [--source verify|check|manual]   a check or verify failed and you want to retry
#        .engineering/round.sh <task-slug> [--unit U] --replanned  the architect wrote a new plan.md after REPLAN
#        .engineering/round.sh <task-slug> [--unit U] --status     print the state (without --unit: every unit)
#        .engineering/round.sh <task-slug> [--unit U] --reset      human only (the guard blocks agents)
#        .engineering/round.sh <task-slug> --gate [--unit U] [--log FILE|-] [--ci]   exit 0 open, 6 closed
#        .engineering/round.sh <task-slug> --cutover     append the cutover line to a v1 log (runlog.sh calls it)
#        .engineering/round.sh <task-slug> --col6 <NODE> <STATUS> <NOTE> [--unit U]   column 6 for a new line (runlog.sh calls it)
# Ledger mode (the slug has .engineering/work/<slug>/): the run log is the ledger; every unit's state is
# recomputed by replaying its ROUND, VERIFY ISSUES, CHECK FAIL and REPLAN done lines. No state file is written.
# State-file mode (no work directory): the old per-slug counter in .engineering/state/<slug>.rounds.
# Flow: rounds 1..max_fix_rounds are fixes. One more failure prints REPLAN (exit 4): stop patching,
# eng-architect attacks the premise and rewrites plan.md, then --replanned (refused, exit 5, while
# plan.md is unchanged). After the re-plan, max_fix_rounds_after_replan more fixes; the next failure
# prints ESCALATE (exit 3) and the task goes to the human. Exit 0 = go ahead and retry.
set -u
task=${1:?usage: round.sh <task-slug> [--unit U] [--replanned|--status|--reset|--gate]}
case "$task" in *[!A-Za-z0-9._-]*) echo "round.sh: task slug may use letters, digits, . _ - only" >&2; exit 64;; esac
shift
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cfg="$root/.engineering/project.yaml"
state="$root/.engineering/state"
mkdir -p "$state"
f="$state/$task.rounds"
here=$(cd "$(dirname "$0")" && pwd)
usage() { echo "usage: round.sh <task-slug> [--unit U] [--source verify|check|manual] [--replanned|--status|--reset|--gate [--log FILE|-] [--ci]|--cutover]" >&2; exit 64; }
unit="" unit_set=0 unit_flag=0 src="" action="" logf="" log_set=0 ci=0 a1="" a2="" a3=""
while [ $# -gt 0 ]; do
  case $1 in
    --unit) [ $# -ge 2 ] || usage; unit=$2; unit_set=1; unit_flag=1; shift 2 ;;
    --source) [ $# -ge 2 ] || usage; src=$2; shift 2 ;;
    --log) [ $# -ge 2 ] || usage; logf=$2; log_set=1; shift 2 ;;
    --ci) ci=1; shift ;;
    --replanned|--status|--reset|--gate|--cutover) [ -z "$action" ] || usage; action=${1#--}; shift ;;
    --col6) [ -z "$action" ] || usage; action=col6; a1=${2:-} a2=${3:-} a3=${4:-}; shift; shift $(( $# < 3 ? $# : 3 )) ;;
    *) usage ;;
  esac
done
if [ $unit_set = 0 ] && [ -n "${ENG_UNIT:-}" ]; then unit=$ENG_UNIT; unit_set=1; fi
if [ $unit_set = 1 ]; then
  [[ $unit =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,23}$ ]] || { echo "round.sh: invalid unit '$unit' (letters, digits, . _ -; 1-24 chars)" >&2; exit 64; }
fi
case $src in ""|verify|check|manual) ;; *) usage ;; esac
[ "$action" = gate ] || { [ $log_set = 0 ] && [ $ci = 0 ]; } || usage
cap() { v=$(sed -n "s/^  $1: *\([0-9][0-9]*\).*/\1/p" "$cfg" 2>/dev/null | head -1); echo "${v:-$2}"; }
max=$(cap max_fix_rounds 2)
max_after=$(cap max_fix_rounds_after_replan 1)
max_replans=$(cap max_replans 1)

ledger() { if [ -x "$here/runlog.sh" ]; then "$here/runlog.sh" path "$task"; else echo "$root/.engineering/work/$task/run.log"; fi; }
plan_file() {
  for p in "$root/.engineering/work/$task/plan.md" "$root/docs/plan.md"; do [ -f "$p" ] && { echo "$p"; return; }; done
}
hash() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }

# ---------- state-file mode (unchanged) ----------
state_mode() {
phase=build n=0 replans=0 plan_sha=none
if [ -f "$f" ]; then
  if grep -q '^[0-9][0-9]*$' "$f"; then n=$(cat "$f")          # v0.3 state file: a bare count
  else
    kv() { v=$(sed -n "s/^$1=\([A-Za-z0-9_]*\)$/\1/p" "$f" | head -1); echo "${v:-$2}"; }
    phase=$(kv phase build); n=$(kv n 0); replans=$(kv replans 0); plan_sha=$(kv plan_sha none)
  fi
fi
save() { printf 'phase=%s\nn=%s\nreplans=%s\nplan_sha=%s\n' "$phase" "$n" "$replans" "$plan_sha" > "$f"; }
log() { # node status note
  if [ -x "$root/.engineering/runlog.sh" ] && [ -d "$root/.engineering/work/$task" ]; then
    "$root/.engineering/runlog.sh" add "$task" "$1" "$2" --note "$3" >/dev/null 2>&1 || true
  fi
}
limit() { if [ "$phase" = after_replan ]; then echo "$max_after"; else echo "$max"; fi; }

case "$action" in
  status) echo "$task: $n/$(limit) fix rounds (phase $phase, replans $replans/$max_replans)"; exit 0 ;;
  reset) rm -f "$f"; echo "$task: reset"; exit 0 ;;
  replanned)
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
  *) usage ;;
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
}

# ---------- ledger mode ----------
# replay <file> <gate|units>: prints TAB separated records
#   SKIP | BAD <unit|-> <reason> | U <unit> <phase> <n> <replans> <pending> <oldest line> <oldest kind>
#   PLAN <unit> <sha256|-> | CLOSED <unit> <message>
replay() {
  awk -F'\t' -v slug="$task" -v mode="$2" -v max="$max" -v maxa="$max_after" -v maxr="$max_replans" '
  function unitfmt(u) { return u ~ /^[A-Za-z0-9][A-Za-z0-9._-]{0,23}$/ }
  function markbad(u, why) { badu=u; badw=why; bad=1 }
  function init(u) { if (!(u in ph)) { ph[u]=iph; n[u]=0; rp[u]=irp; pc[u]=0; h[u]=0; order[++nu]=u } }
  function limit(u) { return ph[u]=="after_replan" ? maxa : max }
  function kindof(ln) { return F[ln,2]=="CHECK" ? "CHECK FAIL" : "VERIFY ISSUES" }
  function oldest(u) { return t[u, h[u]] }
  function scoped(nd, nt) { return nd=="BUILD" || nd=="VERIFY" || nd=="CHECK" || nd=="ROUND" || nd=="REPLAN" || nd=="ESCALATE" || (nd=="BRIEF" && (nt=="BUILD" || nt=="VERIFY")) }
  { L[NR]=$0; NFC[NR]=NF; for (i=1;i<=NF;i++) F[NR,i]=$i }
  END {
    if (NR==0 || L[1] !~ /^# run-log v[0-9]/) { print "BAD\t-\ttruncated: no run-log header line"; exit }
    ver=L[1]; sub(/^# run-log v/, "", ver); sub(/[^0-9].*/, "", ver)
    if (ver!="1" && ver!="2") { print "BAD\t-\tunknown run-log header version v" ver; exit }
    if (NR<2 || L[2] != "ts\tnode\tfrom\tto\tstatus\tround\tsha\tartifact\tnote") { print "BAD\t-\ttruncated: no column line"; exit }
    start=3
    if (ver=="1") {
      c=0; for (i=3;i<=NR;i++) if (NFC[i]>=5 && F[i,2]=="ROUND" && F[i,5]=="cutover") { c=i; break }
      if (!c) { print "SKIP"; exit }
      start=c
    }
    iph="build"; irp=0
    for (i=start;i<=NR && !bad;i++) {
      if (NFC[i]!=9) { markbad("-", "line " i " has " NFC[i] " fields, expected 9"); break }
      nd=F[i,2]; st=F[i,5]; r=F[i,6]; art=F[i,8]; nt=F[i,9]
      if (nd=="ROUND" && st=="cutover") {
        if (r !~ /^\*:[0-9]+$/ || art !~ /^legacy phase=(build|replan_pending|after_replan|escalated) replans=[0-9]+ n=[0-9]+$/) { markbad("-", "line " i ": cutover record is malformed"); break }
        iph=art; sub(/^legacy phase=/, "", iph); sub(/ .*/, "", iph)
        irp=art; sub(/^.* replans=/, "", irp); sub(/ .*/, "", irp)
        for (k=1;k<=nu;k++) { ph[order[k]]=iph; n[order[k]]=0; rp[order[k]]=irp }
        continue
      }
      if (r=="-") { if (scoped(nd, nt)) markbad("-", "line " i ": unit-scoped " nd " line has no unit"); continue }
      u=""
      if (r ~ /^[^:]*:[0-9]+$/) { u=r; sub(/:[0-9]+$/, "", u) }
      if (u=="" || !unitfmt(u)) { markbad("-", "line " i ": bad unit field \"" r "\""); break }
      init(u)
      if ((nd=="VERIFY" && st=="ISSUES") || (nd=="CHECK" && st=="FAIL")) { t[u, h[u]+pc[u]]=i; pc[u]++; continue }
      if (nd=="ROUND" && (st=="verify" || st=="check" || st=="manual")) {
        if (pc[u]>0) { h[u]++; pc[u]-- }
        n[u]++
        if (r != u ":" n[u]) { markbad(u, "line " i ": ROUND count mismatch: round field " r ", replay count " u ":" n[u]); break }
        if (n[u] > limit(u)) ph[u] = (ph[u]=="build" && rp[u] < maxr) ? "replan_pending" : "escalated"
        continue
      }
      if (nd=="ROUND" && st=="reset") { ph[u]="build"; n[u]=0; rp[u]=0; pc[u]=0; h[u]=0; continue }
      if (nd=="REPLAN" && st=="start") { if (art ~ /^plan\.md sha256=[0-9a-f]+$/) { hh=art; sub(/^plan\.md sha256=/, "", hh); pl_sha[u]=hh } ; continue }
      if (nd=="REPLAN" && st=="done") {
        if (ph[u]!="replan_pending") { markbad(u, "line " i ": REPLAN done outside replan_pending (phase " ph[u] ")"); break }
        ph[u]="after_replan"; n[u]=0; rp[u]++; continue
      }
      if (mode=="gate" && (nd=="BUILD" || (nd=="BRIEF" && nt=="BUILD"))) {
        fl=0; fu=""
        if (pc[u]>0) { fu=u; fl=oldest(u) }
        else if (u!="task" && ("task" in pc) && pc["task"]>0) { fu="task"; fl=oldest("task") }
        else if (u=="task") { for (k=1;k<=nu;k++) if (pc[order[k]]>0) { fu=order[k]; fl=oldest(fu); break } }
        if (fl) { print "CLOSED\t" u "\tuncounted " kindof(fl) " at line " fl " before BUILD at line " i "; run .engineering/round.sh " slug " --unit " fu; continue }
        if (ph[u]=="replan_pending" || ph[u]=="escalated") print "CLOSED\t" u "\tBUILD at line " i " while unit " u " is " ph[u]
      }
    }
    if (bad) { print "BAD\t" badu "\t" badw; exit }
    for (k=1;k<=nu;k++) { u=order[k]
      ol=(pc[u]>0 ? oldest(u) : 0)
      print "U\t" u "\t" ph[u] "\t" n[u] "\t" rp[u] "\t" pc[u] "\t" ol "\t" (ol ? kindof(ol) : "")
      print "PLAN\t" u "\t" (u in pl_sha ? pl_sha[u] : "-") }
  }
  ' "$1"
}

load() { # file, mode: sets rep
  srcf=$1
  tmpf=$(mktemp); trap 'rm -f "$tmpf"' EXIT
  if [ "$srcf" = - ]; then cat > "$tmpf"; srcf=$tmpf; fi
  if [ ! -e "$srcf" ]; then rep=$(printf 'BAD\t-\tmissing run log %s' "$srcf"); return; fi
  if [ ! -f "$srcf" ] || [ ! -r "$srcf" ]; then rep=$(printf 'BAD\t-\tunreadable run log %s' "$srcf"); return; fi
  [ "$srcf" = "$tmpf" ] || cp "$srcf" "$tmpf" 2>/dev/null || { rep=$(printf 'BAD\t-\tunreadable run log %s' "$srcf"); return; }
  rep=$(replay "$tmpf" "$2")
}
closed() { echo "rounds: slug $task unit $1: $2" >&2; exit 6; }
is_skip() { printf '%s\n' "$rep" | grep -qx SKIP; }
rec_bad() { printf '%s\n' "$rep" | awk -F'\t' '$1=="BAD"{print; exit}'; }
cutover_legacy() { # "phase replans" recorded by the cutover line, if any
  awk -F'\t' '$2=="ROUND" && $5=="cutover" {a=$8; sub(/^legacy phase=/,"",a); sub(/ n=.*/,"",a); sub(/ replans=/," ",a); print a; exit}' "$(ledger)" 2>/dev/null
}
ustate() { # unit -> uph un urp upc upl ups uplan
  local u=$1 line
  uph=build; un=0; urp=0; upc=0; upl=0; ups=""; uplan=-
  line=$(printf '%s\n' "$rep" | awk -F'\t' -v u="$u" '$1=="U" && $2==u {print; exit}')
  if [ -n "$line" ]; then
    IFS=$'\t' read -r _ _ uph un urp upc upl ups <<< "$line"
    uplan=$(printf '%s\n' "$rep" | awk -F'\t' -v u="$u" '$1=="PLAN" && $2==u {print $3; exit}')
  else
    local legacy; legacy=$(cutover_legacy)
    if [ -n "$legacy" ]; then uph=${legacy%% *}; urp=${legacy##* }; fi
  fi
}
ulimit() { if [ "$1" = after_replan ]; then echo "$max_after"; else echo "$max"; fi; }
status_line() { # unit
  ustate "$1"
  if [ "$1" = task ]; then echo "$task: $un/$(ulimit "$uph") fix rounds (phase $uph, replans $urp/$max_replans)"
  else echo "unit $1: $un/$(ulimit "$uph") fix rounds (phase $uph, replans $urp/$max_replans)"; fi
}
writer() { RUNLOG_WRITER=round "$here/runlog.sh" add "$task" "$@" --unit "$unit" >/dev/null; }
uname_() { if [ "$unit" = task ]; then echo "$task"; else echo "$task unit $unit"; fi; }
flag() { if [ "$unit" = task ]; then echo ""; else printf ' --unit %s' "$unit"; fi; }

legacy_state() { # prints "phase replans n"; fails if the state file exists but does not parse
  local p=build nn=0 rr=0 k
  if [ -f "$f" ]; then
    if grep -q '^[0-9][0-9]*$' "$f"; then nn=$(cat "$f")
    else
      for k in phase n replans; do grep -q "^$k=" "$f" || { echo "round.sh: state file $f does not parse (no $k=)" >&2; return 64; }; done
      p=$(sed -n 's/^phase=//p' "$f" | head -1); nn=$(sed -n 's/^n=//p' "$f" | head -1); rr=$(sed -n 's/^replans=//p' "$f" | head -1)
      case $p in build|replan_pending|after_replan|escalated) ;; *) echo "round.sh: state file $f does not parse (phase=$p)" >&2; return 64;; esac
      case $nn in ''|*[!0-9]*) echo "round.sh: state file $f does not parse (n=$nn)" >&2; return 64;; esac
      case $rr in ''|*[!0-9]*) echo "round.sh: state file $f does not parse (replans=$rr)" >&2; return 64;; esac
    fi
  fi
  echo "$p $rr $nn"
}
bad_exit() { # gate|writer
  local b u why; b=$(rec_bad); [ -n "$b" ] || return 0
  u=$(printf '%s' "$b" | cut -f2); why=$(printf '%s' "$b" | cut -f3)
  [ "$u" = - ] && u=unknown
  if [ "$1" = gate ]; then closed "$u" "$why"; fi
  echo "rounds: slug $task unit $u: $why" >&2; exit 64
}

ledger_mode() {
  lg=$(ledger)
  case $action in
    gate)
      if [ $log_set = 1 ]; then load "$logf" gate; else load "$lg" gate; fi
      bad_exit gate
      if is_skip; then echo "SKIP  rounds: slug $task: legacy v1 log, no unit records"; exit 0; fi
      c=$(printf '%s\n' "$rep" | awk -F'\t' -v u="$unit" -v s=$unit_set '$1=="CLOSED" && (s==0 || $2==u || $2=="task") {print; exit}')
      if [ -n "$c" ]; then closed "$(printf '%s' "$c" | cut -f2)" "$(printf '%s' "$c" | cut -f3)"; fi
      if [ $unit_set = 1 ] && [ $ci = 0 ]; then
        ustate "$unit"
        [ "$upc" -gt 0 ] && closed "$unit" "uncounted $ups at line $upl; the next build step on $unit is refused; run .engineering/round.sh $task --unit $unit"
        if [ "$unit" != task ]; then ustate task
          [ "$upc" -gt 0 ] && closed "$unit" "uncounted $ups on unit task at line $upl; the next build step on $unit is refused; run .engineering/round.sh $task --unit task"
          ustate "$unit"; fi
        if [ "$unit" = task ]; then
          for x in $(printf '%s\n' "$rep" | awk -F'\t' '$1=="U" && $6>0 {print $2}'); do ustate "$x"
            closed task "uncounted $ups on unit $x at line $upl; the next build step on task is refused; run .engineering/round.sh $task --unit $x"; done
        fi
        ustate "$unit"
        { [ "$uph" = replan_pending ] || [ "$uph" = escalated ]; } && closed "$unit" "unit $unit is $uph; the next build step on $unit is refused"
      fi
      if [ $ci = 1 ]; then
        for x in $(printf '%s\n' "$rep" | awk -F'\t' '$1=="U" && $6>0 {print $2}'); do ustate "$x"
          closed "$x" "uncounted $ups at line $upl at the end of the log; run .engineering/round.sh $task --unit $x"; done
      fi
      exit 0 ;;
    cutover)
      [ -f "$lg" ] || exit 0
      head -1 "$lg" | grep -q '^# run-log v1' || exit 0
      awk -F'\t' '$2=="ROUND" && $5=="cutover" {f=1} END {exit !f}' "$lg" && exit 0
      ls_=$(legacy_state) || exit 64
      read -r lp lr ln <<< "$ls_"
      sha=$(git -C "$root" rev-parse --short=12 HEAD 2>/dev/null || echo none)
      printf '%s\tROUND\t\t\tcutover\t*:%s\t%s\tlegacy phase=%s replans=%s n=%s\t\n' "$(date +%Y-%m-%dT%H:%M:%S%z)" "$ln" "$sha" "$lp" "$lr" "$ln" >> "$lg"
      exit 0 ;;
  esac
  [ -n "$unit" ] || unit=task
  if [ "$action" = col6 ]; then
    n_=0; scoped=0
    case $a1 in BUILD|VERIFY|CHECK|ROUND|REPLAN|ESCALATE) scoped=1;; BRIEF) case $a3 in BUILD|VERIFY) scoped=1;; esac;; esac
    if [ -f "$lg" ] && head -1 "$lg" | grep -q '^# run-log v1' && ! awk -F'\t' '$2=="ROUND" && $5=="cutover" {f=1} END {exit !f}' "$lg"; then
      # v1 log before cutover: keep today's bare snapshot
      s="$state/$task.rounds"; [ -f "$s" ] && { if grep -q '^[0-9]*$' "$s"; then n_=$(cat "$s"); else n_=$(sed -n 's/^n=//p' "$s" | head -1); fi; }
      echo "${n_:-0}"; exit 0
    fi
    if [ -f "$lg" ]; then load "$lg" units; ustate "$unit"; n_=$un; else
      legacy=$(cutover_legacy); n_=0; fi
    if [ "$a1" = ROUND ] && [ "$a2" = cutover ]; then echo "*:0"; exit 0; fi
    if [ $scoped = 0 ]; then echo "-"; exit 0; fi
    case $a1:$a2 in
      ROUND:verify|ROUND:check|ROUND:manual) n_=$((n_ + 1)) ;;
      ROUND:reset|REPLAN:done) n_=0 ;;
    esac
    echo "$unit:$n_"; exit 0
  fi
  case $action in
    status)
      if [ -f "$lg" ]; then load "$lg" units; bad_exit writer; else rep=""; fi
      if [ $unit_flag = 1 ]; then status_line "$unit"; exit 0; fi
      units=$(printf '%s\n' "$rep" | awk -F'\t' '$1=="U"{print $2}')
      [ -n "$units" ] || units=task
      for x in $units; do status_line "$x"; done
      exit 0 ;;
  esac
  # writers: cut over a v1 log first
  if [ -f "$lg" ] && head -1 "$lg" | grep -q '^# run-log v1'; then "$here/round.sh" "$task" --cutover || exit 64; fi
  if [ -f "$lg" ]; then load "$lg" units; bad_exit writer; else rep=""; fi
  ustate "$unit"
  case $action in
    reset)
      writer ROUND reset --note "reset by human"
      echo "$(uname_): reset"; exit 0 ;;
    replanned)
      if [ "$uph" != replan_pending ]; then echo "round.sh: $(uname_) is not waiting for a re-plan (phase $uph)" >&2; exit 64; fi
      p=$(plan_file)
      if [ -z "$p" ] || [ "$(hash "$p")" = "$uplan" ]; then
        echo "REFUSED: plan.md is unchanged. The architect must attack the premise and rewrite the plan first." >&2
        exit 5
      fi
      writer REPLAN "done" --note "new plan accepted; $max_after fix round(s) left"
      echo "$(uname_): re-planned. $max_after fix round(s) left, then ESCALATE."
      exit 0 ;;
    "") ;;
    *) usage ;;
  esac
  case $uph in
    escalated) echo "ESCALATE: $(uname_) is with the human. Stop."; exit 3 ;;
    replan_pending) echo "REPLAN: $(uname_) waits for eng-architect to re-plan, then round.sh $task --replanned$(flag)."; exit 4 ;;
  esac
  if [ -z "$src" ]; then
    if [ "$upc" -gt 0 ]; then case $ups in "CHECK FAIL") src=check;; *) src=verify;; esac
    else src=manual; fi
  fi
  if [ "$src" != manual ] && [ "$upc" -gt 0 ]; then writer ROUND "$src" --artifact "ref=L$upl"
  else writer ROUND "$src"; fi
  un=$((un + 1))
  if [ "$un" -gt "$(ulimit "$uph")" ]; then
    if [ "$uph" = build ] && [ "$urp" -lt "$max_replans" ]; then
      p=$(plan_file); if [ -n "$p" ]; then hh=$(hash "$p"); else hh=none; fi
      writer REPLAN start --artifact "plan.md sha256=$hh" --note "fix rounds used: $max"
      echo "REPLAN: $(uname_) used $max fix rounds. Stop patching. Hand eng-architect the evidence to attack the premise"
      echo "(requirement, data model, plan assumptions) and rewrite plan.md, then run: round.sh $task --replanned$(flag)"
      exit 4
    fi
    writer ESCALATE escalated --note "failed after re-plan"
    echo "ESCALATE: $(uname_) still fails after the re-plan. Stop, write what you know to decisions.tsv, and hand back to the human with the evidence."
    exit 3
  fi
  echo "$(uname_): fix round $un of $(ulimit "$uph") (phase $uph)"
}

if [ -d "$root/.engineering/work/$task" ] || [ -d "$(dirname "$(ledger)")" ]; then ledger_mode; else
  case $action in gate|cutover|col6) ledger_mode;; *) state_mode;; esac
fi

#!/usr/bin/env bash
# eng-autonomy: show or set this project's merge autonomy level (L0-L3). See .engineering/autonomy.yaml.
# Usage: eng-autonomy status [--repo PATH]      effective level, why, and the run-log numbers
#        eng-autonomy set L0|L1|L2|L3 [--repo PATH]   human only: confirms on your terminal, writes the
#                                                file; you then commit it on main yourself
# The guard reads the level from the file committed on main/master and drops to L0 after an incident.
set -eu
die() { echo "eng-autonomy: $*" >&2; exit 64; }
cmd=${1:-status}; [ $# -gt 0 ] && shift
lvl="" repo=.
while [ $# -gt 0 ]; do case $1 in --repo) repo=$2; shift 2 ;; L[0-3]) lvl=$1; shift ;; *) die "unknown argument $1" ;; esac; done
root=$(git -C "$repo" rev-parse --show-toplevel 2>/dev/null) || die "not a git repository: $repo"
f="$root/.engineering/autonomy.yaml"
src=$0; while [ -L "$src" ]; do l=$(readlink "$src"); case $l in /*) src=$l ;; *) src=$(dirname "$src")/$l ;; esac; done
here=$(cd "$(dirname "$src")" && pwd)
case $cmd in
  status)
    guard="$root/.engineering/hooks/guard.py"; [ -f "$guard" ] || guard="$here/../hooks/guard.py"
    if command -v python3 >/dev/null 2>&1 && [ -f "$guard" ]; then python3 "$guard" level "$root"; else echo "python3 missing: the guard denies every merge (L0)"; fi
    if [ -f "$f" ] && ! git -C "$root" diff --quiet -- .engineering/autonomy.yaml 2>/dev/null; then
      echo "note: the working-tree autonomy.yaml has uncommitted changes; the guard ignores them until they are on main"
    fi
    if [ -x "$root/.engineering/runlog.sh" ]; then (cd "$root" && .engineering/runlog.sh stats); fi ;;
  set)
    [ -n "$lvl" ] || die "usage: eng-autonomy set L0|L1|L2|L3"
    { : < /dev/tty; } 2>/dev/null || die "no terminal: only a human sets the level, in their own terminal"
    printf 'Set merge autonomy of %s to %s? Type "set %s": ' "$(basename "$root")" "$lvl" "$lvl" > /dev/tty
    IFS= read -r a < /dev/tty || die "no answer"
    [ "$a" = "set $lvl" ] || { echo "unchanged"; exit 1; }
    now=$(date +%Y-%m-%dT%H:%M:%S)
    if [ ! -f "$f" ]; then
      tpl="$root/.engineering/templates/autonomy.yaml"; [ -f "$tpl" ] || tpl="$here/../templates/autonomy.yaml"
      sed "s|__SINCE__|$now|" "$tpl" > "$f"
    fi
    tmp=$(mktemp)
    sed -e "s|^level:.*|level: $lvl|" -e "s|^since:.*|since: $now|" "$f" > "$tmp" && mv "$tmp" "$f"
    echo "wrote level: $lvl, since: $now to .engineering/autonomy.yaml"
    echo "It takes effect when committed on main. In your own terminal:"
    echo "  git -C $root switch main && git -C $root add .engineering/autonomy.yaml && git -C $root commit -m 'autonomy $lvl'" ;;
  *) sed -n '2,6p' "$0"; exit 64 ;;
esac

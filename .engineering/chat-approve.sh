#!/usr/bin/env bash
# chat-approve.sh: record the owner's approval given in Grok Bot chat (approval method B). OFF by default.
# Usage: .engineering/chat-approve.sh intent|spec [<slug>] --by NAME --message-id ID --quote "<owner's words>"
#        .engineering/chat-approve.sh revoke intent|spec [<slug>] --by NAME --message-id ID
# It refuses unless .engineering/autonomy.yaml on main (every copy: local and <remote>/main) says
# `chat_approval: enabled` and the project's risk_tier is within `chat_approval_max_risk_tier` (default low).
# The quote must be the owner's exact words: "duyệt intent <key>", "duyet intent <key>" or
# "approve intent <key>" (spec likewise; <key> is the slug, or "project" in a greenfield project).
# One line is appended to .engineering/approvals.log (guard-protected, commit it with the task), and an
# H1/H2 line to the task's run log. An edit to the file afterwards voids the approval.
# Weaker than method A (a merge on GitHub): it trusts the agent to report the chat truthfully.
set -eu
die() { echo "chat-approve: $*" >&2; exit 64; }
revoke=0
cmd=${1:-}; [ $# -gt 0 ] && shift
if [ "$cmd" = revoke ]; then revoke=1; cmd=${1:-}; [ $# -gt 0 ] && shift; fi
case $cmd in intent|spec) ;; *) sed -n '2,11p' "$0"; exit 64 ;; esac
slug="" by="" mid="" quote=""
while [ $# -gt 0 ]; do
  case $1 in
    --by) by=${2:-}; shift 2 ;; --message-id) mid=${2:-}; shift 2 ;; --quote) quote=${2:-}; shift 2 ;;
    -*) die "unknown option $1" ;; *) slug=$1; shift ;;
  esac
done
root=$(git rev-parse --show-toplevel 2>/dev/null) || die "not a git repository"
cd "$root"
[ -n "$by" ] && [ -n "$mid" ] || die "--by and --message-id are required (who approved, which chat message)"
allowed=$(python3 .engineering/hooks/guard.py chat-allowed . 2>&1) || die "${allowed#OFF  }"
phase=$(sed -n 's/^phase: *\([a-z]*\).*/\1/p' .engineering/project.yaml 2>/dev/null | head -1)
if [ "$phase" = greenfield ]; then key=project; file=docs/$cmd.md
else
  [ -n "$slug" ] || die "give the task slug"
  case $slug in *[!A-Za-z0-9._-]*) die "bad slug" ;; esac
  key=$slug; file=.engineering/work/$slug/$cmd.md
fi
[ -f "$file" ] || die "$file not found"
clean() { printf '%s' "$1" | tr '\t\n\r' '   '; }
if [ $revoke -eq 0 ]; then
  if grep -Eq '<short title>|<testable statement>|^TODO[: ]' "$file"; then die "$file still has template placeholders"; fi
  if grep -Eqi '^Status: *draft' "$file"; then die "$file is still marked Status: draft"; fi
  norm=$(printf '%s' "$quote" | tr -s '[:space:]' ' ' | sed 's/^ //; s/ $//; s/[.!]$//' | tr '[:upper:]' '[:lower:]')
  case $norm in
    "duyệt $cmd $key"|"duyet $cmd $key"|"approve $cmd $key") ;;
    *) die "the quote must be the owner's exact words: \"duyệt $cmd $key\" or \"approve $cmd $key\" (got: \"$quote\")" ;;
  esac
  method=chat
else method=revoke; fi
if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum "$file" | cut -d' ' -f1); else sum=$(shasum -a 256 "$file" | cut -d' ' -f1); fi
log=.engineering/approvals.log
[ -f "$log" ] || printf '# approvals given in chat (method B). Append-only, written by chat-approve.sh.\n# ts\tkind\tkey\tsha256\tmethod\tby\tmessage_id\tquote\n' > "$log"
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date +%Y-%m-%dT%H:%M:%S%z)" "$cmd" "$key" "$sum" "$method" \
  "$(clean "$by")" "$(clean "$mid")" "$(clean "$quote")" >> "$log"
if [ $revoke -eq 1 ]; then echo "revoked chat approval of $cmd for $key"; exit 0; fi
echo "approved in chat: $cmd for $key by $by (message $mid, sha256 ${sum:0:12}). ${allowed#ON  }."
if [ "$key" != project ] && [ -x .engineering/runlog.sh ]; then
  node=H1; [ "$cmd" = spec ] && node=H2
  .engineering/runlog.sh add "$key" "$node" approved --from "$by" --artifact "$file" --note "chat message $mid, sha256 ${sum:0:12}" >/dev/null || true
fi
echo "commit .engineering/approvals.log with the task so the approval shows in the PR"

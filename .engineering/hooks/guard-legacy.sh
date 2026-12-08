#!/usr/bin/env bash
# Legacy shell guard (v0.3 rules), used only when python3 is missing. guard.py is the real guard.
# Reads the hook event JSON on stdin. Denies merges, pushes to main/master, force-push without lease,
# --no-verify, commits on main/master, reading .env files, printing the environment, rm -rf of / or ~.
# Asks or denies deploy and publish commands. It does NOT implement autonomy levels, approvals or
# protected paths: without python3 every merge is denied.
set -u
input=$(cat)

field() { # jq expression
  if command -v jq >/dev/null 2>&1; then printf '%s' "$input" | jq -r "$1 // empty" 2>/dev/null
  elif command -v python3 >/dev/null 2>&1; then printf '%s' "$input" | python3 -c '
import json,sys
d=json.load(sys.stdin)
for path in sys.argv[1].split(" // "):
    v=d
    for k in path.strip().lstrip(".").split("."):
        v=v.get(k) if isinstance(v,dict) else None
    if v: print(v); break' "$1" 2>/dev/null
  fi
}
cmd=$(field '.command // .tool_input.command // .toolInput.command')
event=$(field '.hook_event_name // .hookEventName')
cwd=$(field '.cwd // .workspaceRoot')
[ -n "$cwd" ] && [ -d "$cwd" ] || cwd=${CURSOR_PROJECT_DIR:-${CLAUDE_PROJECT_DIR:-.}}

allow() { if [ "$event" = beforeShellExecution ]; then echo '{"permission":"allow"}'; fi; exit 0; }
deny() {
  msg="Blocked by engineering-team guard: $1"
  if [ "$event" = beforeShellExecution ]; then
    printf '{"permission":"deny","user_message":"%s","agent_message":"%s Stop and hand this step to the human."}\n' "$msg" "$msg"
  fi
  echo "$msg Stop and hand this step to the human." >&2
  exit 2
}
ask() {
  msg="Needs human approval: $1"
  case "$event" in
    beforeShellExecution) printf '{"permission":"ask","user_message":"%s","agent_message":"%s"}\n' "$msg" "$msg"; exit 0 ;;
    PreToolUse) if [ -n "$(field '.tool_input.command')" ]; then
        printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"%s"}}\n' "$msg"; exit 0
      fi ;;
  esac
  deny "$1 (no approval prompt on this surface)"
}

[ -z "$cmd" ] && allow
c=" $(printf '%s' "$cmd" | tr '\n' ' ') "

# Merges are human-only.
case "$c" in *" gh pr merge"*|*" glab mr merge"*|*" origin pr merge"*) deny "merging a pull request is a human step." ;; esac
# Skipping hooks.
case "$c" in *" --no-verify"*) deny "--no-verify skips the project's checks." ;; esac
# Pushes.
if printf '%s' "$c" | grep -Eq '[[:space:];&|]git([[:space:]]+-C[[:space:]]+[^[:space:]]+)?[[:space:]]+push([[:space:]]|$)'; then
  if printf '%s' "$c" | grep -Eq '[[:space:]](origin|upstream)?[[:space:]]*(\+?(HEAD:)?(refs/heads/)?(main|master))([[:space:]]|$)|:(main|master)([[:space:]]|$)'; then
    deny "pushing to main or master. Open a PR from a branch."
  fi
  if printf '%s' "$c" | grep -Eq '[[:space:]](--force|-f)([[:space:]]|$)|[[:space:]]\+[A-Za-z0-9_./-]+'; then
    deny "force-push without --force-with-lease."
  fi
  branch=$(git -C "$cwd" symbolic-ref --short -q HEAD 2>/dev/null)
  if [ "$branch" = main ] || [ "$branch" = master ]; then
    if ! printf '%s' "$c" | grep -Eq 'push[[:space:]]+[^[:space:]]+[[:space:]]+[^[:space:]-]'; then
      deny "push from $branch. Work on a branch."
    fi
  fi
fi
# Commits on main/master.
if printf '%s' "$c" | grep -Eq '[[:space:];&|]git([[:space:]]+-C[[:space:]]+[^[:space:]]+)?[[:space:]]+commit([[:space:]]|$)'; then
  branch=$(git -C "$cwd" symbolic-ref --short -q HEAD 2>/dev/null)
  if [ "$branch" = main ] || [ "$branch" = master ]; then deny "committing on $branch. Create a branch first."; fi
fi
# Secrets.
if printf '%s' "$c" | grep -Eq '(cat|less|more|head|tail|bat|nl|strings|base64|cp|scp)[[:space:]]([^|;&]*[[:space:]/])?\.env([.][A-Za-z0-9_-]+)?([[:space:]]|$)' \
   && ! printf '%s' "$c" | grep -Eq '\.env\.(example|sample|template)'; then
  deny "reading a .env file. Use the variable names, not the values."
fi
if printf '%s' "$c" | grep -Eq '(^|[;&|][[:space:]]*|[[:space:]])(printenv|env|export -p|set)[[:space:]]*($|[;&|])'; then
  deny "printing the whole environment can leak secrets."
fi
# Destructive deletes.
# shellcheck disable=SC2016
if printf '%s' "$c" | grep -Eq 'rm[[:space:]]+(-[A-Za-z]*r[A-Za-z]*f|-[A-Za-z]*f[A-Za-z]*r|-r[[:space:]]+-f|-f[[:space:]]+-r)[[:space:]]+(/|~|\$HOME)([[:space:]]|/?$)'; then
  deny "recursive delete of / or home."
fi
# Deploy and publish need a human.
if printf '%s' "$c" | grep -Eiq '(npm|pnpm|yarn|bun)[[:space:]]+publish|cargo[[:space:]]+publish|gem[[:space:]]+push|twine[[:space:]]+upload|poetry[[:space:]]+publish|uv[[:space:]]+publish|terraform[[:space:]]+(apply|destroy)|pulumi[[:space:]]+(up|destroy)|vercel[[:space:]].*--prod|netlify[[:space:]]+deploy.*--prod|fly(ctl)?[[:space:]]+deploy|kubectl[[:space:]]+(apply|delete|rollout)|helm[[:space:]]+(install|upgrade|uninstall)|(deploy|release)[^[:space:]]*[[:space:]].*(prod|production)|(prod|production)[^[:space:]]*[[:space:]].*deploy'; then
  # shellcheck disable=SC1003
  ask "deploy or publish command: $(printf '%s' "$cmd" | head -c 120 | tr '"\\' "''")"
fi
allow

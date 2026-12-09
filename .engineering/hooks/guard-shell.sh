#!/usr/bin/env bash
# engineering-team guard entry point for every hook surface:
#   Grok Build / Cursor: beforeShellExecution, preToolUse (Write, Delete), subagentStart
#   Claude Code and the Grok Build Terminal UI: PreToolUse (Bash, Edit, Write, MultiEdit, NotebookEdit)
# Reads the hook event JSON on stdin. The rules live in guard.py next to this file.
# Without python3 it falls back to guard-legacy.sh (v0.3 shell rules: no autonomy levels,
# no approvals, no protected paths; every merge is denied).
here=$(cd "$(dirname "$0")" && pwd)
if command -v python3 >/dev/null 2>&1 && [ -f "$here/guard.py" ]; then
  exec python3 "$here/guard.py"
fi
exec bash "$here/guard-legacy.sh"

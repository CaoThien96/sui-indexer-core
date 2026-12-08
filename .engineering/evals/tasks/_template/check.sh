#!/usr/bin/env bash
# Exit 0 when the agent's result is acceptable. Runs inside the task's worktree.
# Prefer behavior checks: a test that failed at base and passes now, lint clean,
# a command's output, a file's content. Example:
#   .engineering/check.sh --fast && <your test command for the behavior>
set -eu
echo "replace me" >&2
exit 1

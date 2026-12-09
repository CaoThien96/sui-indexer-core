---
name: eng-autopilot
description: Work a queue of tasks unattended and stop each one at a verified, green PR. Merges only what the project's autonomy level and the guard allow (L0, the default, means never). Keeps a decision trail and run logs. Use when the human says run the queue, overnight, or keep going.
disable-model-invocation: true
---

# Autopilot to verified PRs

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE. This follows pstack's autopilot-stack idea: stop at verified. Merging is added only through the guarded autonomy levels in docs/AUTONOMY.md.

## Rules
- Approvals come first. A task whose intent (and spec when needed) is not approved (`guard.py approval . intent <slug>`: merged on GitHub, `eng-approve`, or chat when enabled) waits; work the next one. A queue item whose request is vague needs `eng-ba` and therefore the human, so it waits too; never use the skip path just to unblock an item.
- The queue is the grant. Items outside it, and anything the human named as theirs, stop at merge-ready.
- One owner per task, running `eng-orchestrate`. Owners run in parallel off the default branch, never stacked unless one task builds on another.
- Each owner pushes early, then after each finished unit, so a replacement can pick up the branch.
- Force-push only your own branch, with `--force-with-lease` pinned to the SHA you last pushed.
- A verifier that never wrote the code proves each PR at its code-ready SHA. Green CI alone is not a verdict.
- Block only for something you can show: a failing run at the head, a broken spec line, a user-facing bug.
- Anything that loosens a gate (raised budget, allowlist entry, skipped check, autonomy level) is the human's. Agents cannot write project.yaml, autonomy.yaml or the hooks; the guard blocks it.
- Merge: at L0 stop at merge-ready. At L1+ eng-release-ops tries `gh pr merge` once per PR; a guard block means merge-ready for the human, never a retry by another route.

## Decision trail
Append one row per decision to `.engineering/work/<slug>/decisions.tsv`: ts, phase, decision, why, evidence (SHA, PR, path), result. Append only. Correct a wrong row with a new row. Before handing back, check that every row's evidence exists.

## Audit tick
Every hour (`/loop 1h` where available), check each owner by its side effects (pushes, trail rows, CI), not its status text. Replace an owner that shows nothing new past its expected runtime. A tick that changed nothing stays quiet.

## Morning
An unattended run ends with a catch-up for the human (`/eng-catchup`): what needs them first, what merged or was reverted, evidence sampled. The human's review the next morning is part of the loop, not optional.

## Stop
On the human's stop, every owner stops writing and reports where it is (`runlog.sh resume <slug>`). Final report: each PR with link, verdict, evidence, merged or not and by whom, open questions.

---
name: eng-prune-prose
description: Audit the agent-facing prose (AGENTS.md, skills, roles, REVIEW.md, project rules) and shrink it. A rule that must always hold becomes a lint, type, test or hook and its prose is deleted; stale or duplicated text goes; only judgment calls stay, short. Use for /eng-prune-prose, when AGENTS.md is over budget (check.sh warns), or every few weeks.
disable-model-invocation: true
---

# Prune prose: checks over instructions

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack (its no-prose idea). See NOTICE.

Prose is the weakest layer: nothing fails when an agent skips it, it goes stale, and every line costs context in every session. Code and architecture come first, then checks, then runtime verification, and prose last.

## 1. Inventory
List every rule in `AGENTS.md`, `REVIEW.md`, the `eng-*` skills and roles, and project rule files. One row each in a table: rule, where it lives, what enforces it today (a check, a hook, nothing), last time it was broken (git log, run logs, `decisions.tsv`).

## 2. Decide each row
- **Enforceable** (a machine can tell right from wrong): write the lint, type, test or hook with an error message that names the fix (`/eng-correct` shows how), prove it fails on a real past mistake, then delete the prose.
- **Already enforced**: delete the prose, keep one line in the rule table naming the check.
- **Judgment** (needs taste or context): keep it, one sentence, in the one file that needs it.
- **Stale, duplicated or never broken in months**: delete it.

## 3. Prove and keep it short
- One commit per converted rule; the new check runs in `.engineering/check.sh` and CI.
- `check.sh` warns when `AGENTS.md` is over `max_agents_md_lines` (default 150). Skills stay under about a screen.
- A prose change to a skill or role is an agent-config change: run `/eng-eval` when the effect is in doubt.
- Rule files are agent config: the human reviews these PRs (never auto-merged).

Report: the table with the decision per row, the checks added, lines removed.

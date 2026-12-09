---
name: eng-catchup
description: Morning catch-up after overnight or unattended runs. Builds a short report from the run logs, git and GitHub (what moved, what merged or was reverted, what waits on the human: intent PRs to merge, PRs to review, escalations, incidents) and samples a few merged changes to check. Use for /eng-catchup, "what happened overnight", or as a scheduled Grok Bot routine.
disable-model-invocation: true
---

# Catch-up: read what the agents did, then act on it

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

## Gather (facts only)
1. `git fetch`, then `.engineering/runlog.sh catchup --since <last catch-up, default 24 h>`. It prints the tasks that moved, what each waits for, totals and commits on main. Nothing in it is estimated.
2. `gh pr list --state open --author <agents' identity>` and `gh pr list --state merged --search "merged:>=<since>"`: link every PR to its task slug (`eng/<slug>`, `intent/<slug>`, `spec/<slug>`).
3. `runlog.sh stats` for the trend: first-pass PASS, revert rate, incidents.

## Sample
Pick up to 3 merged PRs since the last catch-up, riskiest first (size, risk class, files touched). For each, open its `verify-report.md` and evidence files, not the diff alone. Anything that looks wrong: say so with the evidence, and propose a revert or a fix task. A wrong class of mistake becomes a check (`/eng-correct`), not a note.

## Report (one screen, the human's language)
1. Needs you now: intent PRs to merge (approval), PRs to review, escalations, incidents, chat confirmations of a restatement. One line each with the link.
2. Done since last time: merged, reverted, verdicts.
3. Sampled: what you checked and what you found.
4. Numbers: the stats lines that changed.
Never merge, approve or revert yourself; propose and wait.

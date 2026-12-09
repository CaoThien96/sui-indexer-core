---
name: eng-maintain
description: Close the loop after release. A deterministic script watches one metric against its rolling band; at 1 sigma it logs, at 2 sigma an agent diagnoses read-only, at 3 sigma an agent may open a PR or trigger a pre-approved runbook only. Use to set up or run maintenance for a project.
disable-model-invocation: true
---

# Maintain: bands, tiers, back to intent

Source: the Maintain stage of Anthropic's AI-native SDLC playbook, adapted.

## Set up (once per project)
1. Pick one metric with a stable baseline: CI failure rate, post-deploy error rate, p95 latency, or PR cycle time.
2. Write a deterministic detector (mean and standard deviation over a rolling window). Version it and unit-test it. No model in detection.
3. Fill `.engineering/maintain/bands.yaml` from the template: metric, baseline window, tiers.
4. Write and rehearse the rollback runbook in `.engineering/maintain/runbook.md` before any agent may call it.

## Right after a merge (watch.sh)
`eng-release-ops` runs `.engineering/watch.sh <slug>`: the read-only commands the human listed under `watch.checks` in project.yaml, each first checked by the guard, each result logged as a WATCH line in the task's run log. A real failure becomes `runlog.sh incident <slug> "<evidence>"`, which drops the project's merge autonomy to L0 and counts against promotion in `runlog.sh stats`. No checks listed means nothing was watched; the report says so.

## Tiers
- 1 sigma: log only.
- 2 sigma: run `eng-release-ops` (watch mode) read-only. Its draft `intent-draft.md` goes to the human's triage queue; when the human takes it up, `eng-lead` sends it to `eng-ba` to firm up (or takes the skip path if the fix is small and clear).
- 3 sigma: an agent may open a PR into the normal review gate, or run a runbook listed in bands.yaml as pre-approved. Nothing else.

## Always
- The agent acts up to the production gate and never past it. No production credentials in agent sessions.
- Every shipped fix adds an eval task for that incident class.
- Dismissed findings tune the bands.
- Triggers: a CI schedule, a monitoring webhook, or a Grok Bot routine that runs the detector and starts the watcher. Codebase gardening routines (lint debt, flaky tests, stale docs): see docs/GROK-BOT.md in the kit.

---
name: eng-orchestrate
description: Run one engineering task through the team graph (intake by the BA or skip, intent, H1, spec, H2, plan, build, simplify, verify, re-plan, PR, merge by autonomy level, watch) with run logs, six-field briefs, loop caps counted by script, and human gates the guard enforces. Use for /eng-orchestrate <goal>. done means <check>.
disable-model-invocation: true
---

# Orchestrate one task (the eng-lead flow, after eng-ba intake)

Read `AGENTS.md` and `.engineering/project.yaml`. If the repo has no `.engineering/`, stop and tell the human to run `eng-onboard <repo>` (existing repo) or `eng-new <name>` (new project) from the kit. If `project.yaml` says `phase: greenfield`, follow the Greenfield section first.

Resuming? `.engineering/runlog.sh resume <slug>` prints the last entries, the last brief, the round state and the next step. Trust it over memory.

## 0. Frame and choose the path
Restate the goal in two lines. Decide how the request gets its intent, and say which path you took:
- **BA path** (default for anything vague, large, with several readings, or with product direction missing): hand the request text and the repo path to `eng-ba` (there is no slug yet; the BA picks it with the human, so there is no brief file at this node). The BA asks the human the few questions that matter, picks the slug with them, writes `intent.md` and logs `INTAKE done --from eng-ba --to eng-lead`. You do not clarify the request or write `intent.md` yourself.
- **Skip path** (small and clear): all of these hold: a clear bug with a repro and expected vs actual, or a change stated in one sentence naming the behavior; no risk class touched (new-architecture, migration, security, money, public-api); a done check you can run; no open product question. Pick the slug (letters, digits, `.`, `_`, `-`), log `runlog.sh add <slug> INTAKE skipped --from human --to eng-lead --note "<why skipped>"`, and write the minimal intent yourself in step 1.
- The human can force either path ("ask the BA", "skip the BA"). Their word wins. If unsure, use the BA.
No done check, no work: the BA proposes one with the human, or on the skip path you propose one you can run. `INTAKE` creates `.engineering/work/<slug>/run.log`. Start `decisions.tsv` there from the kit template. The task branch is `eng/<slug>` (`gates.branch_prefix`), created by you; the gates find the task from it. The BA's untracked `intent.md` moves with the branch.

## 1. Intake and gate H1 (INTAKE by eng-ba, or skip)
- BA path: `eng-ba` writes `.engineering/work/<slug>/intent.md` from the template with the human (it writes nothing else; check with `scope.sh ba --slug <slug>`), then asks the human to run the approval below and reports the path, slug, done check and open questions to you. You take the intent as written. If it is wrong, send it back to the BA; an edit by you voids the approval and `scope.sh lead` fails it.
- Skip path: write the minimal `intent.md` from the template yourself (problem, outcome, acceptance criteria, non-goals), ask only product questions, log `INTENT done`.
Then stop and ask the human to run, in their own terminal:

    eng-approve intent <slug>

It records the file's hash; any later edit voids it. The guard refuses agents' code commits on `eng/<slug>` and `check.sh` fails `gates` until the approval matches. You cannot approve for them, and you do not continue before it exists (`guard.py gate . eng/<slug>` prints OPEN).

## 2. Route by size
- Small bug (one file area, obvious cause, no risk class): skip the Architect; write a three-line `plan.md` yourself and go to step 5.
- Normal: steps 3 to 9.

## 3. Spec, options, risk classes, gate H2
Brief `eng-architect` (`runlog.sh brief <slug> --node DESIGN --from eng-lead --to eng-architect --input "<intent path>" --done "spec.md and plan.md written"`). It writes `spec.md` with an options table for every material choice and marks risk classes: new-architecture, migration, security, money, public-api.
H2 is needed when any class is marked, when `risk_tier: high`, or when `gates.spec_approval: true`. Then the human runs `eng-approve spec <slug>`; until then the guard keeps the code gate closed. Log `DESIGN done`, and `H2 approved` comes from `eng-approve` itself.

## 4. Plan
`eng-architect` writes `plan.md`: files that change, ordered units that each end in a check, risks, proof, rollback. Units on disjoint files may run in parallel worktrees (at most 3).

## 5. Build
One `eng-builder` per unit, fresh context, on `eng/<slug>` (or `eng/<slug>/<unit>` for parallel worktrees). Brief with `--node BUILD`. Retries go through `.engineering/round.sh <slug>`. Log `BUILD done` with the SHA. Run `scope.sh builder --base <brief base> --slug <slug>`.

## 6. Simplify (author does not judge their own slop)
Brief `eng-architect` with `--node SIMPLIFY` to review the diff into `simplify.md`. If it lists removals, brief a fresh `eng-builder` (not the one that wrote the code) in simplify mode to apply them, `check.sh` after each. Simplify is not a fix round. Log `SIMPLIFY done`.

## 7. Verify, fix rounds, re-plan
Brief `eng-verifier` with `--node VERIFY` at the code-ready SHA: fresh context, another model family when available, only the SHA and file paths. Never the Builder's chat or summary. Record its verdict exactly: `runlog.sh add <slug> VERIFY <PASS|ISSUES|BLOCKED> --sha <SHA> --from eng-verifier`.
- ISSUES: run `round.sh <slug>`. Exit 0: a new builder gets the report (step 5). 
- Exit 4, REPLAN: stop patching. Brief `eng-architect` with `--node REPLAN` and the verifier evidence: attack the premise (requirement, data model, plan assumptions) and rewrite `plan.md`. Then `round.sh <slug> --replanned`; it refuses while plan.md is unchanged. A changed risk class means H2 again.
- Exit 3, ESCALATE: stop. Hand the task to the human with the run log and the evidence.
Findings tagged `repeat` go to the Architect for LEARN (`/eng-correct`) as their own task.

## 8. Package and merge
After PASS, brief `eng-release-ops` (`--node PR`): `pr.md` with evidence and a Merge danger note, PR opened from `eng/<slug>`. Merge follows `.engineering/autonomy.yaml` on main:
- L0 (default): the human merges. Log `MERGE human` when they tell you.
- L1-L3: Release & Ops runs `gh pr merge <n> --squash` once; the guard allows it only when the machine checks pass (verifier PASS at the head SHA in run.log, CI green, size limits, no forbidden risk class, no protected paths, approvals valid). Blocked means the human merges; never retry another route.

## 9. Watch and close
After the merge, `eng-release-ops` runs `.engineering/watch.sh <slug>` over the project's watch window and writes `watch.md`. A real defect after merge: `runlog.sh incident <slug> "<evidence>"`. That drops the project to L0 until the human sets the level again, and starts a new intent. Report with the PR link, verdicts, and anything `unverified`. Deploying to production stays with the human at every level.

## Greenfield mode (new project, little or no code yet)
Applies while `phase: greenfield`. The approvals use `docs/` and the key `project`.

- **Intent.** `eng-ba` fills `docs/intent.md` with the human (skip path: you, for a small clear request). They run `eng-approve intent` (no slug). Nothing else proceeds until then.
- **Spec.** `eng-architect` writes `docs/spec.md` (options table: choose the stack here if none is set and log it in `docs/decisions.tsv`). The human runs `eng-approve spec`; for a new project the stack choice counts as new-architecture.
- **Plan.** `docs/plan.md`. Unit 1 is the walking skeleton: the thinnest end-to-end path that starts, answers and can be driven by the verify loop, test first.
- **Walking skeleton before features.** Build unit 1 on `eng/skeleton`. Done means: `check.sh` passes with real lint, test and build commands in project.yaml (the human adds them; project.yaml is human-only), `/eng-create-verify-skill` produced a working `verify-<app>` skill, and `eng-verifier` returns PASS with evidence.
- **Leave greenfield.** After the human merges the skeleton PR, ask them to set `phase: active` in project.yaml. Each feature is then its own task under `.engineering/work/<slug>/`.

## Caps
Fix rounds: `max_fix_rounds` (default 2), then one re-plan (`max_replans`), then `max_fix_rounds_after_replan` (default 1), then ESCALATE. Wall time per task: `max_minutes` (default 90). All counted by `round.sh`, never by you.

Loop and gate design: docs/ARCHITECTURE.md in the kit. Autonomy levels: docs/AUTONOMY.md.

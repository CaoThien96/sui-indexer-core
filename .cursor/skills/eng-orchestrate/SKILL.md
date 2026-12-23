---
name: eng-orchestrate
description: Run one engineering task through the team graph (intake by the BA or skip, intent approved on GitHub, restatement, spec, H2, plan, build, simplify, verify with runtime evidence, re-plan, PR, merge by autonomy level, watch) with run logs, six-field briefs, loop caps counted by script, and human gates. Works from Grok Bot chat (primary) or an editor. Use for /eng-orchestrate <goal>. done means <check>.
disable-model-invocation: true
---

# Orchestrate one task (the eng-lead flow, after eng-ba intake)

Read `AGENTS.md` and `.engineering/project.yaml`. No `.engineering/`? Stop and tell the human to run `eng-onboard <repo>` or `eng-new <name>`. `phase: greenfield`? Follow the Greenfield section. Resuming? `.engineering/runlog.sh resume <slug>` prints where the task stopped; trust it over memory.

**Where code runs.** In an editor or a Grok Build cloud agent the repo's hooks run the guard. A Grok Bot agent on its own machine has no hooks: prefer launching a cloud agent on the GitHub repo for code; for a small change done on the machine, check every push, gh, deploy-like or deleting command first with `python3 .engineering/hooks/guard.py check-command "$PWD" "<cmd>"` (advisory). The real gate is GitHub: protected main, required `eng-checks`, the owner's review (`eng-github check`).

## 0. Frame and choose the path
Restate the goal in two lines. Decide how the request gets its intent, and say which path you took:
- **BA path** (default for anything vague, large, with several readings, or missing product direction): hand the request and the repo path to `eng-ba`. It asks the human the few questions that matter, picks the slug with them, writes `intent.md` and logs `INTAKE done --from eng-ba --to eng-lead`.
- **Skip path** (small and clear): a clear bug with a repro and expected vs actual, or a one-sentence change naming the behavior; no risk class touched (new-architecture, migration, security, money, public-api); a done check you can run; no open product question. Log `runlog.sh add <slug> INTAKE skipped --from human --to eng-lead --note "<why>"` and write the minimal intent yourself.
- The human can force either path ("ask the BA", "skip the BA"). If unsure, use the BA.
No done check, no work. The task branch is `eng/<slug>` (`gates.branch_prefix`); the gates find the task from it.

## 1. Intake and gate H1 (INTAKE by eng-ba, or skip)
The intent must be approved before any code. Methods, in order of strength:
- **A, GitHub (default):** from `origin/main` create `intent/<slug>`, commit only `.engineering/work/<slug>/intent.md`, push, `gh pr create --title "intent: <slug>"`. The human reads it and merges it (works from a phone). Approved = this exact file is on `origin/main`: under branch protection only a merged PR puts it there.
- **C, terminal:** the human runs `eng-approve intent <slug>` (records the file's hash locally).
- **B, chat (off unless the human enabled it on main):** only if `guard.py chat-allowed .` prints ON and the human wrote exactly `duyệt intent <slug>`: run `.engineering/chat-approve.sh intent <slug> --by <name> --message-id <id> --quote "<their words>"`. It trusts you to report the chat truthfully, so never use it on a paraphrase.
Then `git fetch`, branch `eng/<slug>` from `origin/main` and check `python3 .engineering/hooks/guard.py approval . intent <slug>` prints APPROVED. Log `H1 approved --note "<method, PR or message>"`. Any edit to the intent voids it. You never approve.

## 2. Restate (before design or code)
Write `restate.md`: the goal, who it is for, the done check, and what you will not do, in your own words. Ask the human to confirm in chat; a mismatch goes back to the BA. Log `RESTATE done`. A builder restates its unit in its first line the same way.

## 3. Route by size
Small bug (one file area, obvious cause, no risk class): skip the Architect, write a three-line `plan.md` and go to step 5. Otherwise steps 4 to 9.

## 4. Spec, options, risk classes, gate H2, plan
Brief `eng-architect` (`runlog.sh brief <slug> --node DESIGN --from eng-lead --to eng-architect --input "<intent path>" --done "spec.md and plan.md written"`): `spec.md` with an options table for every material choice, risk classes marked, then `plan.md` (ordered units that each end in a check, at most 3 parallel, risks, proof, rollback).
H2 is needed when any class is marked, when `risk_tier: high`, or when `gates.spec_approval: true`. Approve it like H1: a spec-only PR (`spec/<slug>`) the human merges, or `eng-approve spec <slug>`. Rebase `eng/<slug>` on `origin/main` after the merge.

## 5. Build
One `eng-builder` per unit, fresh context, on `eng/<slug>`. Brief with `--node BUILD --unit <U>` (the unit name from plan.md). Retries go through `.engineering/round.sh <slug> --unit <U>` after the recorded failure. Log `BUILD done` with the SHA; run `scope.sh builder --base <brief base> --slug <slug>`.

## 6. Simplify (the author does not judge their own slop)
Brief `eng-architect` with `--node SIMPLIFY` to write `simplify.md`. If it lists removals, a fresh `eng-builder` that did not write the code applies them, `check.sh` after each. Log `SIMPLIFY done`.

## 7. Verify, fix rounds, re-plan
Brief `eng-verifier` with `--node VERIFY --unit <U>` at the code-ready SHA: fresh context, another model family when available, only the SHA and file paths. Save its report verbatim as `verify-report.md` and log `runlog.sh add <slug> VERIFY <PASS|ISSUES|BLOCKED> --sha <SHA> --from eng-verifier --artifact .engineering/work/<slug>/verify-report.md`. Done means runtime evidence (`eng-done-evidence`); a PASS without the report is refused.
- ISSUES: `runlog.sh add <slug> VERIFY ISSUES --unit <U> ...`, then `round.sh <slug> --unit <U>`. Exit 0: a new builder gets the report (step 5).
- Exit 4, REPLAN: brief `eng-architect` with `--node REPLAN` and the evidence to attack the premise and rewrite `plan.md`, then `round.sh <slug> --unit <U> --replanned`. A changed risk class means H2 again.
- Exit 3, ESCALATE: stop; hand the human the run log and the evidence.
Findings tagged `repeat` go to the Architect for LEARN (`/eng-correct`) as their own task.

## 8. Package and merge
After PASS, brief `eng-release-ops` (`--node PR`): `pr.md` with the evidence and a Merge danger note, PR from `eng/<slug>`, CI watched. Merge follows `.engineering/autonomy.yaml` on main:
- L0 (default, and always while agents share the owner's GitHub account): the human merges on GitHub. Log `MERGE human` when they tell you.
- L1-L3: Release & Ops runs `gh pr merge <n> --squash` once where the guard runs; blocked means the human merges. GitHub's required review still applies.

## 9. Watch and close
`watch.sh <slug>` over the watch window, `watch.md`. A real defect after merge: `runlog.sh incident` (drops to L0); a revert: `runlog.sh revert <slug> <sha>`. Report the PR link, verdicts and anything `unverified`. Production deploys stay human at every level.

## Greenfield (new project, little or no code)
Applies while `phase: greenfield`. Artifacts in `docs/`, approval key `project`. Order:
1. **Short intent.** `eng-ba` fills the half-page `docs/intent.md` (who it is for, top 3 features, done means, not now) and sets `Status: proposed`; approve it like H1 (an intent-only PR). A draft is never approved.
2. **Restate** it in your own words (`docs/restate.md`); the human confirms. The stack, if not set, is decided now with the human and logged in `docs/decisions.tsv`.
3. **Walking skeleton before features** on `eng/skeleton` (unit 1 of `docs/plan.md`): the thinnest end-to-end path, test first. Done means `check.sh` passes with real lint, test and build commands in project.yaml (the human adds them), `/eng-create-verify-skill` produced a working `verify-<app>` skill, and `eng-verifier` PASS with evidence.
4. **Prototypes for what is uncertain**, one throwaway branch each (`eng/proto-<topic>`, never merged), logged in `docs/prototypes.md`; the answer goes to `docs/decisions.tsv`.
5. **Short spec** (`docs/spec.md`) only for what the prototypes kept; H2 only when it marks a risk class or the project is high risk. Then one task per feature.
6. After the human merges the skeleton PR, ask them to set `phase: active`.

## Caps
Fix rounds `max_fix_rounds` (default 2), one re-plan, `max_fix_rounds_after_replan` (default 1), then ESCALATE. Wall time `max_minutes` (default 90). Counted by `round.sh` per unit, never by you. Design notes: docs/ARCHITECTURE.md and docs/GITHUB.md in the kit.

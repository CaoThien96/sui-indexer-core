# Review instructions

## Passes
Run each pass on its own and tag each finding with its pass:
- Bugs: logic errors, broken edge cases, regressions.
- Security: injection, auth gaps, secrets or personal data in code or logs.
- Compliance: the diff matches spec.md and plan.md for the task, no more and no less; no weakened tests.
- Slop: dead code, one-caller wrappers, comments that justify a workaround, new copies of a pattern the repo is removing.

## Evidence
A verdict needs runtime evidence: the commands from plan.md "Proof" and their output. "It compiles" is not evidence.

## What important means
Important: breaks behavior, leaks data, or breaks a policy. Everything else is a nit.

## Cap the nits
At most five nits, then a count of the rest.

## Do not report
Generated files and anything `.engineering/check.sh` already enforces.

## Repeat findings go to LEARN
A finding you have seen before in this repo (same class, another task) is tagged `repeat`. eng-lead
sends every `repeat` to eng-architect for LEARN (`/eng-correct`): prefer a design change, then a
lint/type/test check that rejects it with a message pointing at the fix, prose in AGENTS.md last.
The finding is closed when the new check fails on the old mistake.

## Who approves
Findings never approve or block on their own. A human merges, unless `.engineering/autonomy.yaml`
on main grants L1 or higher and the guard's machine checks pass.

# sui-token-analytics

## Commands
- all checks: `.engineering/check.sh`

## Things agents get wrong here
- (add a line only after the same mistake happens twice, then turn it into a check with /eng-correct)

<!-- engineering-team:begin (managed by onboard-project.sh; edit outside this block) -->
## Engineering team
This repo uses the engineering-team kit. Read `.engineering/project.yaml` for stack, commands, risk tier, caps and gates. Team rules:
- Done means a check. Run `.engineering/check.sh` and paste its output before saying done.
- No code before the human runs `eng-approve intent <slug>` (and `eng-approve spec <slug>` when spec.md marks a risk class). Task branches are `eng/<slug>`.
- Fix rounds: `.engineering/round.sh <task>` (max 2, then REPLAN, then ESCALATE). Obey its exit code.
- Branch work only. Never deploy, publish, force-push or push to main. Merging follows `.engineering/autonomy.yaml` on main (L0: a human merges) and the guard.
- Never edit or delete a test to make it pass during a fix.
- Task artifacts and the run log go in `.engineering/work/<task>/`. Briefs: `.engineering/runlog.sh brief`. Resume: `.engineering/runlog.sh resume <task>`. Review policy is `REVIEW.md`.
- Roles: eng-ba -> eng-lead -> eng-architect -> eng-builder -> eng-verifier -> eng-release-ops. Start with `/eng-orchestrate <goal>. done means <check>.` A vague request goes to eng-ba first; a small, clear one may skip it.
- Prove user-visible changes with the `verify-sui-token-analytics` skill.
- If project.yaml has `phase: greenfield`: get `docs/intent.md`, then `spec.md`, then `plan.md` approved by the human before code; walking skeleton first. See `/eng-orchestrate`.
<!-- engineering-team:end -->

# sui-token-analytics

## Commands
- all checks: `.engineering/check.sh`

## Things agents get wrong here
- (add a line only after the same mistake happens twice, then turn it into a check with /eng-correct)

<!-- engineering-team:begin (managed by onboard-project.sh; edit outside this block) -->
## Engineering team
This repo uses the engineering-team kit. Read `.engineering/project.yaml` for stack, commands, risk tier, caps and gates. Team rules:
- Done means runtime evidence. Run `.engineering/check.sh` and the `verify-sui-indexer-core` skill on the running app; the evidence report goes in `verify-report.md`, not just a diff.
- No code before the intent is approved: the owner merges a PR that holds only `.engineering/work/<slug>/intent.md` (default), or runs `eng-approve intent <slug>`; chat approval only if `autonomy.yaml` on main enables it. Check with `python3 .engineering/hooks/guard.py approval . intent <slug>`. Same for `spec.md` when it marks a risk class.
- Restate the goal in your own words (`restate.md`) and get it confirmed before design or code. Task branches are `eng/<slug>`.
- Fix rounds per unit: `.engineering/round.sh <task> --unit <U>` (max 2, then REPLAN, then ESCALATE). Obey its exit code.
- Branch work and PRs only. Never deploy, publish, force-push, push to main, approve a PR or merge (`.engineering/autonomy.yaml` on main; L0: the owner merges on GitHub). Never edit `.github/workflows/`, `CODEOWNERS` or `.engineering/` config.
- Where hooks do not run (a Grok Bot agent on its own machine), check each push, gh, deploy-like or deleting command with `python3 .engineering/hooks/guard.py check-command "$PWD" "<cmd>"` first.
- Never edit or delete a test to make it pass during a fix.
- Task artifacts and the run log go in `.engineering/work/<task>/`. Briefs: `.engineering/runlog.sh brief`. Resume: `.engineering/runlog.sh resume <task>`. Review policy is `REVIEW.md`.
- Roles: eng-ba -> eng-lead -> eng-architect -> eng-builder -> eng-verifier -> eng-release-ops. Start with `/eng-orchestrate <goal>. done means <check>.` A vague request goes to eng-ba first; a small, clear one may skip it.
- If project.yaml has `phase: greenfield`: short `docs/intent.md` approved, restated, walking skeleton with check.sh and the verify skill before features, prototypes for open questions, short `docs/spec.md` after. See `/eng-orchestrate`.
<!-- engineering-team:end -->

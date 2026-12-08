---
name: eng-create-verify-skill
description: Generate a project-local verify-<app> skill that launches the app, checks it is healthy, drives features as a user would, and keeps evidence. Works for any stack. Use when a project has no scripted way to prove behavior, or when onboarding left a verify stub.
disable-model-invocation: true
---

# Create the project's verify skill

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

The output is read later by an agent who has never seen this app. Write for that reader.

## 1. Learn the repo, not the human
Start from `.engineering/project.yaml` (stack, commands, surface) that onboarding detected. Then confirm from the repo:
- Surface: web UI, API, CLI or TUI, desktop, mobile, library. Pick the main one and list the others.
- Run: the documented dev command, ports, env vars, seed data, auth.
- Drive: existing harnesses first (browser tests, HTTP tests, expect or PTY scripts). Otherwise a browser driver for web, a PTY or tmux session for CLI, plain HTTP for services, a small script that calls the public API for a library.
- Observe: screenshots, transcripts, response bodies, logs, exit codes, database state.
- Isolate: can two copies run side by side (ports, data dirs)? If not, say so.
If the app does not build or start as checked out, fix that or report it before writing the skill.

## 2. Write the skill
Fill `.cursor/skills/verify-<app>/SKILL.md` (onboarding left a stub there) with real commands from this repo, no placeholders:
- Launch: exact command, and how to know it is ready to use (not just that a process answers). Include teardown.
- Doctor: one read-only health check to run first and after anything surprising.
- Drive: real selectors, routes, commands. Prefer stable handles over coordinates.
- Evidence: what to capture and where (`.engineering/evidence/<task>/`, gitignored). Prove the user path, the resulting state and side effects. Mocks only at a real external boundary.
- Cleanup: stop only what you started, never kill by process name. Evidence survives cleanup.
- Helpers: any script you add is executable and its usage is shown in the skill.

## 3. Seed a feature map
`features/README.md` plus one file for each of the top 3 to 5 user features, each with: how a user reaches it, how to drive it, what end state proves it works, gotchas. Never weaken a journey to make it pass.

## 4. Prove the skill
Run it once end to end: launch, doctor, drive one feature, capture evidence, clean up, confirm the evidence still exists. A skill that was never run is a draft.

---
name: verify-sui-token-analytics
description: Launch, health-check, drive and capture evidence for sui-token-analytics (library, unknown). Use to prove a change works on the real app before reporting done.
---

# Verify sui-token-analytics

Status: STUB written by onboarding from detected commands. Run `/eng-create-verify-skill` once to replace the parts marked TODO-VERIFY with real, tested steps.

## Launch
Dev command detected: `TODO-VERIFY: no dev command detected`
TODO-VERIFY: ready signal (log line, port, prompt), ports, env vars, seed data, teardown.

## Doctor
TODO-VERIFY: one read-only health check.

## Drive
TODO-VERIFY: real routes, selectors or commands for each feature in `features/`.

## Evidence
Save to `.engineering/evidence/<task>/` (gitignored). Capture the action and the resulting state, not only the last screen.

## Cleanup
Stop only processes this skill started. Never kill by name. Keep the evidence.

## Checks
`.engineering/check.sh` runs: none detected

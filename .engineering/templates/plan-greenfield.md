# Plan: <name>

Unit 1 is fixed. Later units are written after the skeleton and the prototypes, from the short spec.

## Order of work
1. Walking skeleton, branch `eng/skeleton`: the thinnest path a user could trigger end to end (one request in,
   one stored result, one answer out), test first. Done means all of:
   - `.engineering/check.sh` PASS with real lint, test and build commands in project.yaml (the human sets them)
   - `/eng-create-verify-skill` produced `verify-<app>`, and it launches, drives and captures the skeleton
   - eng-verifier PASS with the evidence report, the PR merged by the human
2. Prototypes for the open questions in intent.md, one throwaway branch each (`eng/proto-<topic>`), never merged.
   Log each in docs/prototypes.md and every lasting choice in docs/decisions.tsv.
3. docs/spec.md, short, only for what the prototypes showed is worth keeping. Then one task per feature.

## Proof
The verify-<app> journey for each of the top 3 features in intent.md.

## Rollback
Before users: delete the branch or revert the PR.

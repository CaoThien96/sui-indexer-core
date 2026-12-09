# Spec: <short title> (from intent.md <date>)

Status: draft. Not started. Written from the approved intent.md; the human approves it before plan.md.

## Requirements
- R1: <testable statement>

## Options considered
One table per material choice (data store, pipeline, API shape, major dependency, state model).
At least two real options, each one you would defend. "Use the framework default" is not a comparison.

| Option | Fits the criteria how | Cost and risk | Verdict |
| --- | --- | --- | --- |
| A: <option> | <evidence: file:line, benchmark, doc> | <tradeoff> | chosen |
| B: <option> | <evidence> | <tradeoff> | runner-up: wins if <condition> |

Criteria: <what decides it, in order>. Log the choice in decisions.tsv.

## Design
<Data shapes first, then the flow. Name the existing pattern you follow.>

## Risk classes
Mark every class this change touches. Any mark means the human approves this spec (gate H2,
`eng-approve spec <slug>`) before the plan is built. migration and money are one-way doors:
never auto-merged at any autonomy level.
- [ ] new-architecture (a new service, store, queue, framework or module boundary)
- [ ] migration (schema or data migration, backfill, format change of stored data)
- [ ] security (auth, permissions, secrets, crypto, input handling at a trust boundary)
- [ ] money (payments, billing, pricing, invoices, refunds)
- [ ] public-api (an API, SDK, CLI, schema or event other teams or users depend on)

## Out of scope
-

## Done means
<The command or observation that proves each requirement.>

## Concerns flagged
<Security, data, UX, cost. Write "none found" only after checking.>

## Decisions on open questions from intent.md
-

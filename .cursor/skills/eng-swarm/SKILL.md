---
name: eng-swarm
description: Fan out N parallel workers (coverage slices or a race on one brief), collect their results, and return one report. Use for wide verification, multi-file sweeps, or exploring options in parallel.
disable-model-invocation: true
---

# Swarm

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

1. Frame. State the done check and the single report the swarm must return. Choose the shape: slices (each worker covers a part) or race (N workers, same brief). For a race, declare the selection rule first: first pass, rank all, or best of.
2. Isolate. Each worker that writes gets its own branch or worktree. No two workers write the same file. Workers that verify get the exact SHA.
3. Brief. Every brief stands alone: goal, scope, slice, how to verify, what to report (`PASS`, `ISSUES` with every provable issue, or `BLOCKED`).
4. Launch all at once, in the background. Cloud agents when the work does not need this machine.
5. Aggregate. Drop a result that does not name its SHA and method and rerun that worker once. A second miss is a gap, and a gap is not a pass.
6. Report one table: slice, verdict, evidence. Then issue one-liners and gaps. Never paste raw worker output.

Caps: at most 8 workers unless the human raised it. Swarms cost tokens fast; prefer slices over races.

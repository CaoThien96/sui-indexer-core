# Simplify list: <slug> at <SHA>

Written by eng-architect after the builder's check passes. Applied by a fresh eng-builder that did
not write the code. Behavior must not change; `.engineering/check.sh` runs after every removal and
a removal that breaks it is reverted. Only files the builder's diff touched.

| # | path:line | Remove or merge | Why (dead code, unused export, one-caller wrapper, comment restating code, impossible guard, duplicate helper) |
| --- | --- | --- | --- |
| 1 | | | |

Keep: comments that state a non-obvious external constraint. Nothing to remove? Write "none" and the SHA.

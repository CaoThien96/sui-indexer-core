---
name: eng-done-evidence
description: Define a checkable done condition before work starts and prove it on the real artifact before reporting done. Use at the start and the end of any coding task, and whenever an agent says done.
---

# Done means a check, and the check has evidence

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

## Before work
Write one line: `done means <check>`. A good check is a command with an exit code, an observable state (a response body, a row, a screenshot that matches), or a measured number with its method. "Looks right" and "it compiles" are not checks.

## Before reporting done
- Run the check on the real thing: the built app, the real endpoint, the actual file. Not a mock you wrote, not a cached output, not your own summary.
- When a check fails, suspect the way you observed it before you suspect the system.
- Prefer a script you can rerun over a one-time look. Commit it when a reviewer will want to rerun it.

## Report format
First line: `PASS`, `ISSUES` or `BLOCKED`. Then one line per claim with its proof: command plus the tail of its output, `path:line`, SHA, or evidence file path. Label anything you did not run `unverified`. Never hand the human a check you could have run.

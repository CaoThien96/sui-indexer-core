---
name: eng-done-evidence
description: Define a checkable done condition before work starts and prove it on the real, running artifact before reporting done; the proof is an evidence report (SHA, commands, outputs, evidence files), not a diff. Use at the start and the end of any coding task, and whenever an agent says done.
---

# Done means a check, and the check has runtime evidence

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

## Before work
Write one line: `done means <check>`. A good check is a command with an exit code, an observable state of the running app (a response body, a row, a screenshot that matches), or a measured number with its method. "Looks right", "it compiles" and "the diff is small" are not checks.

## Before reporting done
- Run the check on the real thing: the built and launched app, the real endpoint, the actual file. Not a mock you wrote, not a cached output, not your own summary, not the diff.
- When a check fails, suspect the way you observed it before you suspect the system.
- Prefer a script you can rerun over a one-time look. Commit it when a reviewer will want to rerun it.

## The evidence report
Reviewers read this instead of trusting the diff. It is `verify-report.md` in the task folder (the Lead saves the Verifier's report there; `runlog.sh add <slug> VERIFY PASS` refuses without it):
- SHA verified, and how the app was launched (command, port, data)
- each check: the command and the tail of its output, or the observation
- evidence files under `.engineering/evidence/<slug>/`: screenshots, transcripts, response bodies, logs
- what was not verified, labeled `unverified`

## Report format
First line: `PASS`, `ISSUES` or `BLOCKED`. Then one line per claim with its proof: command plus the tail of its output, `path:line`, SHA, or evidence file path. Never hand the human a check you could have run.

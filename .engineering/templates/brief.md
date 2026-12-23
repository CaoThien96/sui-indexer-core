# Brief format (written by `.engineering/runlog.sh brief`, do not hand-write)

Every handoff between roles starts with these six fields, then only file paths, no chat history:

    PROJECT_ID: <name in project.yaml>
    RUN_ID: <slug>-<YYYYMMDD of the first log line>
    NODE: INTENT | DESIGN | BUILD | SIMPLIFY | VERIFY | REPLAN | PR | WATCH | LEARN
    FROM → TO: <role> → <role>
    INPUT: <paths the next role must read>
    DONE WHEN: <command or observation that ends the node>

Then the base SHA (for `scope.sh --base`), the round state from `round.sh --status`, the `Unit: <U>` and `Check:` lines for BUILD briefs, and the
task branch. Briefs are saved in `.engineering/work/<slug>/briefs/NN-<NODE>.md` and logged as
BRIEF lines in `run.log`, so a fresh agent can resume with `.engineering/runlog.sh resume <slug>`.

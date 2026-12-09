---
name: eng-eval
description: Measure whether a change to the agents' setup (AGENTS.md, a skill, a hook, a model) makes them better or worse, with blinded candidates and a judge from a different model family. Use before promoting any change to the kit or a project's agent config.
disable-model-invocation: true
---

# Blinded eval

Credit: ideas adapted in our own words from pstack by Lauren Tan (MIT), https://github.com/cursor/plugins/tree/main/pstack. See NOTICE.

## Two layers
- Regression suite: 20 to 50 real tasks from recent work in `.engineering/evals/tasks/`, each with a deterministic `check.sh`. Run with `.engineering/evals/run.sh` on a schedule and whenever agent config changes. A drop in pass rate blocks the config change until a human looks.
- Bake-off: for a contested change, compare variant A and B on a few tasks with a judge.

## Blinding rules
- The candidate never sees the words eval, judge, rubric, score, benchmark, candidate, arena or experiment in its prompt, folder or file names. `run.sh` refuses prompts that contain them.
- The prompt reads like a normal request from a user.
- Do not ask the candidate which skills it used. Grade that from what it actually opened and from the code.
- Candidates do not know other candidates exist.
- The judge knows it is judging, sees outputs only under neutral labels (A, B), never model names, and scores both sets in one pass on one scale.
- The judge runs on a different model family from every candidate.

## Steps
1. Write what is under test and 3 to 6 rubric criteria. Only the judge sees the rubric.
2. One clean workdir per candidate with the variant in place.
3. One organic prompt, the same for all.
4. Run candidates in parallel.
5. Run the blinded judge.
6. Read every output yourself. If you disagree with the judge, the rubric is unclear or a model is biased. Say which.

Report: variant, rubric, notes per candidate, judge verdict, your synthesis, promote or not.

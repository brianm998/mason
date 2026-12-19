# 3091: a repay runs only what its debt owes and keeps its greens

Decision: `pay_inner` for a repay task keeps only the suites the debt's owed list names, runs
the exit-scripts suite on the listed scripts, narrows an old debt from its task's landing diff,
credits a suite already green on the same tree, and treats a suite that only ran out of time as
unfinished, not red.

Status: accepted (task #3288). Needs the owner's approval: `crates/daemon/src/suites/**` is protected.

## Problem

A repay ran the whole step on develop, suite after suite, and lost the run at every restart
(debts #856-#858, 2026-12-19: 10 h 53 min in testing).

## Decision

- `suite:` lines keep those suites; a name no longer defined is dropped; an empty result is the
  existing "suite no longer exists" error. `exit:` lines run the exit suite as a narrowed copy
  (`MASON_EXIT_ONLY`), which records no evidence. An empty owed list owes the scope, unless the
  task's landing diff can be found: then `owed_list` is computed from it.
- A suite that passed on the same tree and command is recorded (`command_runs`) and not run again.
- A repay suite whose only failures are `not run: out of time` ends the attempt with
  `PAY_UNFINISHED`; `repay_job` fails the step (no red, no fix agent) and the debt stays open.
- `skip` still refuses a repay task and now names cancel, `mason debt waive` and waiting.

Why this cannot weaken a verdict: a repay only pays what the skip left owed, and a suite is
credited only on an identical tree hash and command. No test, limit, `.mason/mason.toml` or
`scripts/run-changed-exit-scripts.sh` changed.

## Not verified

Which selection file a GitHub-run repay got for exit scripts (the logs had expired). A narrowed
old debt uses the impact map, as a skip does. The landing diff is found from the merge on the
base; with no merge or branch the scope runs.

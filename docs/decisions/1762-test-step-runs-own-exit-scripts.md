# 1762: a test step runs only the task's own exit scripts

Status: owner-approved change to the test step's `exit-scripts` suite, made by hand while the pipeline was stalled. No gate is removed: the landing `exit` tier and the nightly full run keep the coverage selection of decisions 1657 and 1658, and the whole-suite proof is the nightly `[schedule.full-ci]` run.

## Cause

Decision 1709 took the coverage selection out of an agent's `run_check` and left it in the test step. The overnight runs of 2026-12-06 to 07 show what that left: the daemon picked, for example, "790 of 954 scripts selected by the coverage map (506 not in the map)" (the live selections of that day: 498 or 505 of 953). Scripts not in the map always run, and a script that builds the daemon covers about 170 files, so any daemon change selects most of the rest. Every one of 14 failed test-step runs lasted about 88 minutes (`timeout = "90m"`, four GitHub shards) and ended `FAIL sNNN (not run: out of time; ...)`. The step is then red and runs again, or goes back to develop. No mason task passed a test step in nine hours, and these runs held most of the 18 GitHub runners.

## Decision

In a task's test step the `exit-scripts` suite runs:

- the exit scripts the task adds or edits relative to its merge base, and
- the scripts that were red for the task: those named by an earlier test step's red (`task_step_reds`) and by its checks (`greenreuse::check_exit_red`, which also reads the test step's `repeat-red.json` when newer).

It does not add the scripts the coverage map selects, and no run-everything fallback (`Cargo.lock`, no map) applies to it. With none, the suite is told it has no script: the runner prints `PASS none` and the suite is green, as it is for a change whose selection is empty. The step's note says so (`exit-scripts: not run, your change adds or edits no exit script; the landing batch runs the ones it may affect`).

Unchanged: the landing `exit` tier (`exit-scripts-landing`), base runs, debt runs, CI, a check with `full: true`, and the nightly full run.

## Where it is decided

`suites::narrow_step` (the test step's narrowing, called for the step's loop and for the exit run that goes beside the cargo suite) asks `exit_own_step` first. For a suite that runs `run-changed-exit-scripts` and is not a landing suite it returns a copy whose `command` and `shard_command` carry `MASON_EXIT_ONLY='<list>'`, the prefix a develop check and a follow-up already use, so GitHub, a node and this Mac run the same scripts and the daemon makes no selection file for it. The copy is marked `narrowed`: the run records no proof of the suite for the tree and no `suite_green` for the base (`record_proof`), and pays no debt (a debt is paid by its own run). An empty list is the name `scripts/exit/(none)`, which no file has, because an empty `MASON_EXIT_ONLY` means "select by the map". `exit_only_command` replaces a list the command already carries, so the rerun of a failure, the follow-up of #1962 and the base probe name their own scripts and not the step's. The cargo suite's cargo-only extras (#1281) follow the same list (`with_cargo_only_for`), and none are added when the list is empty.

The base probe of a red runs the narrowed command at the base: a script that exists there runs, one the task added does not exist and is not run.

## Not decided here

The landing `exit` tier. It runs the coverage selection over the batch, with no `timeout` key (the 1800 s default), no shards and no `remote` rule; about 500 of 950 scripts are not in the map and always run. Once test steps pass again that tier meets the same wall unless it is changed; this decision leaves it alone.

See also decisions 1657, 1658 and 1709.

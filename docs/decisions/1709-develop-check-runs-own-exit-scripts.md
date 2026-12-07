# 1709: a develop check runs only the task's own exit scripts

Status: owner-approved change to the develop step's check. No gate is removed: the test step and the landing batch keep the coverage selection of decisions 1657 and 1658.

## Cause

An agent's `run_check` (name `tests`) ran the `exit-scripts` suite over the whole coverage selection. Most exit scripts build or run the daemon, so almost any change selected 120 to 490 scripts, and a `Cargo.lock` change selected all of about 920. On GitHub that is four runners up to the 5400 s limit, and the run usually ended "N passed, M failed, K not run (time budget 5400 s)", often with failures that were red on the base. Agents then called the check again. Over four days these checks used 185 h of GitHub run time, more than the whole test step. The test step runs the same selection once per round, and the landing batch runs it again over the merged tree, so the check repeated work that two later gates do anyway.

## Decision

In a develop-step check the `exit-scripts` suite runs:

- the exit scripts the task adds or edits relative to its merge base, and
- the scripts that were red for the task: those that failed in its last `exit-scripts` check, and, when the test step went red after that check, the exit scripts that step named (`repeat-red.json`). A check that passes clears its record, so a script that failed once is not run again for ever.

It does not add the scripts the coverage map selects, and no run-everything fallback (a `Cargo.lock` change, no map, an untraced map) applies to it. With nothing to run, the check says so and does not start the suite:

`exit-scripts: not run here, your change adds or edits no exit script; the test step runs the ones it may affect.`

and with scripts: `exit-scripts: 2 script(s): your own (s1650, s1719). The scripts your change may affect run in the test step, not here.`

Decision 1762 later gave the test step the same list; the rest of this paragraph is as written for 1709. Unchanged then: the test step, the landing tiers (`exit-scripts-landing`), base runs, repeat checks, the known-red ledger and CI. A check with `full: true` also keeps the suite's own selection: it is the agent's explicit request for the wide run, and it cannot make the test step smaller.

## Where it is decided

In `TestChecks::run_suites_as` (`crates/daemon/src/jobs.rs`), the code that runs an agent's `run_check`: for a check that is not a `build` or `unit` kind, not a fast-track check (which has its own list) and not `full`, it takes the branch's own scripts and the task's red scripts (`greenreuse::exit_scripts_for_check`, `exitcov::check_selection`) and puts them on the suite's command as `MASON_EXIT_ONLY=...`, and on the shard command for GitHub (`keep_exit_split`), the same prefix a fast track already uses. The runner (`scripts/run-changed-exit-scripts.sh`) already reads that variable on every placement, so GitHub, a node and this Mac behave the same, and the daemon's selection file is neither made nor read for such a command. The test step runs its suites through `suites.rs`, which never reads this path; the prefix is on a copy of the suite held by the check, not in `.mason/mason.toml` or in anything an agent can set in its worktree or environment.

The cargo suite's cargo-only extras (#1281) follow the same list: its command's helper call gets the list, so it runs the cargo tests of the scripts that run and, with no script, none.

## Green reuse

The check keeps no `exit-scripts` entry in the task's greens (`greens.json`), and removes an old one: a green of a few scripts must not stand for the suite in a later check, and no other reader of that file exists (the test step records its own proof through `suites.rs`, which a check never calls). A check's own record of failed scripts is `check-exit-red.json` in the task's directory. The earlier path that re-ran, after a green, the scripts the files changed since it selected (`greenreuse::exit_scripts_to_run`) is gone; nothing else called it.

## Not decided here

Whether a check should also run the scripts that cover code the change edits when those are few. The measured case for the check was that the selection is rarely few.

See also decisions 1657 and 1658.

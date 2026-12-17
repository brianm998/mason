# 2752: retire the separate fail-first phase

Supersedes decision 1565. Amends decision 1452, points 1, 3 and 4 (point 2 falls with point 1;
points 5 and 6 stand).

## Decision (owner approved, testing audit item R2)

1. A test step runs each suite once. There is no separate first run and no history-picked
   tests (`fail_risk`, `fail_history`, the 14-day window and `FirstPhase` are gone).
2. The task's own reds (not known-red, at most 20) are written to `.mason/run.json` as `first`.
   In `scripts/test-shard.py` each shard runs the names of `first` it owns before the rest of
   each executable, in one `--exact` invocation. A red there stops the shard: it skips the
   other executables and the doc tests, prints `test-shard: stopped at a red from the first
   list` and exits 1. Everything else runs once, as before.
3. The last round still runs in one go: `first` is not written then, so the base check sees a
   complete run (1452 point 5).
4. A suite with no shard command has no `first` mechanism and runs its pick in one go. A
   package-narrowed suite with reds since the last green step stays narrowed only when its
   pick names every red (`reds_in_pick`: the pick's `selected_tests` filters); otherwise it
   runs whole, as it did before decision 1452. This narrows less than 1452 did.
5. The store table `round_phases` stays; `phase1_ms` is written as null and the report reads old
   and new rows. The step note reads `fail-first: N own red(s) run first in each shard`.

## Why

Measured since 12-07: the first phase ran in 783 of 809 rounds, took 14.5 minutes on average,
ended the round red 2.5% of the time and saved 17.7 minutes in all, for 85.8 runner-hours.

## Not verified

The savings were not re-measured. Package-narrowed suites with reds now mostly run whole, which
costs more than 1452 did in those rounds; how often was not measured.

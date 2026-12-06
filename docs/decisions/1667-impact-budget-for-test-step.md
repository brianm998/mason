# 1667: A time budget on the extra tests the test step picks

Status: accepted (task #1672); the trust edits below wait for the owner.

## Decision

A suite may set `impact_budget = "20m"`. In a task's test step the selection is split into
must-run tests (tests the diff adds or changes, the unit tests of the edited files, the smoke set,
tests the map could not vouch for) and extras (the coverage map's impact picks). Extras are ranked:
failed in their last run first, then function-level map hits before file-level ones, then cheapest
by recorded `test_times` median, then name. They are added until the next one would pass the
budget. A test with no recorded time counts as the median of the suite's recorded times. With a
budget, a target is no longer run whole because most of its tests were picked. Without
`impact_budget` behaviour is unchanged.

Deferred extras are written to `<task dir>/deferred-tests.txt` (`bin id/test name`) and one line is
logged per suite and added to the step's note: "N impact-selected tests deferred to landing: over
the 20 min budget".

## Why deferring is not weakening a gate

Every deferred test still runs before the change reaches `develop`: the landing batch tier runs
its own selection and the whole workspace. The test step only decides what runs early.

## Trust

`suites.rs` is protected and needs the owner's approval. `.mason/mason.toml` is not edited here: the
definition check runs the old parser, which rejects `impact_budget`. After this lands, the owner adds
`impact_budget = "20m"` to `suite.cargo-workspace` (a protected file); until then the budget is off.

## Not verified

- "Failed in last run" uses the tests that failed since the last green step (`reds`), not a store
  query of every past run.
- `task show` and the monitors' timeline do not show the deferred count yet; only the step note and
  the log line do.
- Function-level hits come from the map's `tests_running`; #1585/#1587 were not consulted beyond that.
- The suites.rs wiring has no test of its own.

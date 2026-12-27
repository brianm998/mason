# 3834: A cut-off test step reruns what did not finish, then gives no result

Status: proposed (task 4118; verdict logic under `suites/**` and `cutrerun.rs`, waits for the owner's approval).

## Decision

A task's test step run that is stopped at its time limit, with no failing test of the task's own:

1. runs what did not finish once, by the plan landing uses (decision 2463). Failures that were set aside (flaky, quarantined, red at the base) do not stop the plan; any other `FAILED` line does, and then the same pick runs again whole. A suite with no plan (not cargo, or the log cannot say) also runs its pick again once;
2. is green only if that rerun is green (`excused` when something was set aside);
3. gives no result (`check_no_result`, no red round) when the rerun is cut off too, naming where both ran and the tests running at both stops.

A failing test of the task's own stays red. The time limit is unchanged. Landing, debt and ledger runs are unchanged.

## Trade-off

A test the task itself made hang no longer costs a red round: the tests still running at the kill have no result, so they are not the task's failures. The step stops and names them; `check_no_result` is retried as other outside failures are, so a real hang is tried again before the owner sees it.

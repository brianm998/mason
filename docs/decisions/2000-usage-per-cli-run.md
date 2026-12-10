# 2000: usage is kept per CLI run and summed per attempt

Context: task 2182. A step attempt can run the CLI several times under one attempt key; each
report replaced the last in `usage_runs` (primary key `attempt`), so credits, budgets and every
token view under-counted.

Decision: a new table `usage_run_parts`, keyed `(attempt, part)`, where `part` is the run's own
identity: the step host's id (`t2179r12666-2`), which is the same when a restarted daemon follows
that run again from byte zero. Storing a part replaces that part only, then rewrites the
attempt's `usage_runs` row as `SUM` over its parts in the same transaction. So a replayed report
is never counted twice, two different runs always both count, and every reader of
`usage_runs` stays as it was (one row per attempt, `attempts` counts attempts, not runs).
Adapters without a host id get an id unique to the process and the clock.

Rejected: a summing upsert on `usage_runs` (`cost = cost + new`). A report is cumulative over
the runs it drove, and the same run is reported again after a restart; adding would count those
twice, and telling a replay from a new run needs the run's identity anyway. A per-run row in
`usage_runs` itself would have changed every reader and the "attempts" figures.

Consequence: old rows are carried over as part `''` and are not corrected. The holds' inputs
change (they now see the sum); the hold logic in `holds.rs` does not.

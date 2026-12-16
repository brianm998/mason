# 2753: An exit-scripts run for no script is not dispatched

The audit counted 1,365 of 1,770 exit-scripts check jobs that ran no script. A check now makes
the runner's selection on the coordinator (`exitcov::decide_local`) where it has no short list of
its own (full, fast track, a kind, unknown branch files). An empty selection that is not `all` is
not dispatched: the check says `exit-scripts: no script selected, not run`, and the suite is
"not selected" (no evidence, no green). A selection of `all` is never empty. Shards are
`min(max, scripts)` (`exit_shards`), used by the landing narrowing, the test step's own-script
narrowing and `keep_exit_split`, so one script is one run and not four jobs.

Not done: (d), answering all-cargo-only selections from the cargo run without dispatch. The
measurement that would justify it was not possible (see docs/stages/s3001.md).

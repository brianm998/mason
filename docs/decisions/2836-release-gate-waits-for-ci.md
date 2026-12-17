# Decision 2836: the release gate waits for pending CI

The gate used to fail a build (and burn its number) when CI on the base was running or being
rerun. It now polls, bounded by `[train.ci_wait] max_minutes` (default 120). This loosens no
check: after the wait the same `gate` function judges the last reading; red ends the wait at
once; the override is unchanged. It only waits longer before judging. The gate edit waits for
the owner's approval.

Rerun requests are kept in a file in the data dir instead of a process-local set.

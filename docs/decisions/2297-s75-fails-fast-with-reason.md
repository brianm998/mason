# 2297: s75 fails fast with the reason

A failed or cancelled task that a script waits for another state on will not reach it, so waiting out the timeout only hides the reason. s75 now fails at once and prints `task show` for each task. The expected outcome (landed) is unchanged. The cause was the fixture: its develop command ran as a worktree setup step in the landing worktree and committed there (`crates/definition/src/model.rs:288`, `crates/daemon/src/jobs.rs:2108`). It now does nothing outside a task (no `MASON_TASK`). The daemon is unchanged.

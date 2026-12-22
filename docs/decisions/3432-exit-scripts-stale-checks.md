# 3432: s706 approves its gated edits

`s706` checks that a task's edited workflows never reach the runner, so its fixture must keep
editing them. Those paths are gated, and landing holds such a task for the owner.

The script approves with `mason task approve` and still waits for `landed`. Stopping at
`landing` would also turn it green, but would no longer show that the task can finish after a
remote run.

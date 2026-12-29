# 4055: dropped release jobs are rerun alone beside a real failure

**Context.** In djukebox builds 0.1.0-19 and 0.1.0-22 GitHub dropped `macOS App` and
`macOS App Store` failed on its own, so the dropped job was never asked for again (3455) and the
build reported a missing runner the owner could do nothing about.

**Decision.** Amends 3455 and 3511. When a run ends with runnerless jobs beside a real failure,
MASON reruns only the runnerless ones (`POST /actions/jobs/{id}/rerun`), one per GitHub run at a
time, at most twice per job since the last owner retry, with no pauses and no window
(`[train.runner_wait] max_minutes = 0` still asks for nothing). Such a build cannot become ready
and holds the train's lock, so it does not wait 12 hours. Nothing is asked when the owner
cancelled, when a failed job is `cancelled` for another reason, or when any destination upload ran
in the same GitHub run. A GitHub run that ends `cancelled` with a runnerless job and a job that
failed on its own counts as failed.

**Trade-off.** GitHub reruns a job's dependants and the jobs API does not give them, so an upload
by a job that does not depend on the dropped one also stops the rerun. Reading the workflow graph
was rejected in 3511.

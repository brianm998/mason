# 3610: A green gate job in an unfinished run lifts the freeze

Decision 0149 says the gate holds the freeze until the job is green again. A green job in a run that has not finished counts for that. Waiting for the whole run let a job queued for a runner (a macOS job) keep a fixed base frozen for hours.

While a gate job holds landing, the watch also reads the jobs of the newest unfinished run of that workflow, if it is newer than the job's last red run. Only `success` of the frozen job counts: it clears that job's red and freeze. Red, cancelled, skipped or unfinished changes nothing, and no other job is judged from the run. `last_run` does not move, so the run is processed whole when it finishes, and a gate job red in it (a rerun) freezes again.

**Cost.** GitHub's run list is asked with `status=completed`, so while a freeze is held the pass makes one more list request (without that filter) and at most one jobs request per frozen workflow. None of this happens otherwise.

**Trade-off.** Only the newest unfinished run is looked at. If every newer push starts a run before the previous one's gate job ends, the lift waits for a finished run, as before.

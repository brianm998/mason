# 1997: an answered GitHub poll counts as activity, and a batch's polls reach every member

Status: accepted (task 2183).

The pipeline-wide stall alarm reads, per running step, the later of its last output (else its
start) and the last answered poll of its remote run (`progress::last_activity`). Only an answered
poll of a GitHub run sets it (`Daemon::progress_polled`, called by `batch_progress::task_beat` and
the batch beat), not any heartbeat or message: landing's own `alive()` while a stacked batch waits
on the one below does not count, so a stuck batch below still trips the alarm. A run whose polls
stop being answered goes quiet again; GitHub answering "in progress" for a hung job is left to the
run's own limit, as before.

A landing batch's suite runs show on its first member's record, an open run of that task, so a
GitHub run could not tell it was a batch's and beat only that record (since #2108; before it, no
record at all). `task_beat` and `task_phase` now ask whether the record is a batch member's (a
landing record counts `phases`, and an unfinished batch row lists the task) and then write every
member still in the batch. No protected suite code changed for it.

While a batch promotes, the members' message carries the promote's sub-step
(`batch_progress::member_message`): `batch: develop moved (2 commits; fold 1); re-checking:
<suite> on GitHub: step 4 of 7 (cargo test)`, then `batch: pushing`. The progress ticker writes a
changed promote state on the members (`promote_tick`); beats add the run's step. `mason landing`
prints the promote words under a promoting batch, and the stall alert's "Likely:" list names a
promoting batch (`batch_progress::stall_reasons`).

The promote and beat states stay process-wide statics keyed by batch id, as s1444 left them: one
daemon per process in production; worlds in one test binary share them.

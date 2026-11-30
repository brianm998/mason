# 1401: revert the batch that turned the base red

Decision: a landed batch is reverted by the daemon only when it is the single batch between the last green and the first red commit of the red gate jobs, the covering suites are red at its merge and green at the base it was pushed onto, and nothing says a person should decide. It is off by default and a dry run when switched on.

## Rules

- **Gate jobs only, whatever `freeze_on_gate` says.** MASON's own definition watches the whole CI workflow as the gate without freezing; the red is as real.
- **Window by ancestry, not by time.** A batch is in a job's window when its head is in the first red commit and not in the last green one. A job red when first seen has no green and no window. The windows of all red gate jobs together must hold exactly one batch.
- **Proof.** The suites that list a red job in `ci_jobs` run at the merge and, if that is red, at the parent. Where both CI and the run name failing tests they must share one. A network failure or a run cut off at its limit proves nothing and is tried again after ten minutes. No covering suite: no revert.
- **The parent is recorded, not guessed.** It is read just before the push. `head^1` is wrong for a batch of several tasks or one that folded in a moved base, so a batch without a recorded base is never reverted.
- **Held.** Not reverted: a task of the batch that is no longer landed; a task whose change was held for the owner (a hold the review approved does not count); another batch landed on top; a project that lands by pull request.
- **Cap.** `max_reverts_per_day` in any 24 hours, counted from before the push. Asked again, with the holds, just before pushing.
- **The revert** is one commit that takes the base from the batch's merge back to its parent, picked onto the present tip and pushed by fast-forward only. If the tip has moved past the batch, the suites must be green on the result first. A conflict holds the batch.
- **Send back.** The old task head is already in the base and would count as landed, so each task's branch starts again at the revert with its own merge applied, and a new event, `Reopened`, takes the task from landed to developing with the red as feedback. All tasks of the batch go back: the runs do not say which one broke it.
- **Freeze.** A job whose batch was reverted holds no freeze until a run of a commit containing the revert is red.

## Rejected

- Reopening to queued: the task would explore again, and its branch and feedback are about developing.
- Splitting the batch to revert only the culprit: more runs while the base is red.

## Trust

`landing.rs` (it pushes to the base), `core/task.rs` (landed is no longer the end for a reverted task) and `scripts/exit/**` are protected paths and wait for the owner. The decision itself is in `revert_blame.rs`, which is not in `PROTECTED`; the owner may want to add it.

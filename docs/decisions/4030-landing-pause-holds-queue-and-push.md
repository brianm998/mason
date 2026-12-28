# 4030: a landing pause holds the queue and the push, not the owner's order

Task #4266. A pause of mode `landing` (or `all`) used to hold only a task entering its landing
step. Tasks already queued went on forming batches and landing.

## Rules

- While the pause lasts, no batch forms from the queue (normal, solo group, red lane) and no
  batch of a dead daemon is reopened. A queued task's wait names the pause and who set it.
- A running batch finishes its checks and then waits before it pushes to the base. When the
  pause ends it goes through the usual moved-base check, so what moved meanwhile is verified.
  The wait is not judged as a stuck step, and the step's time counts from the end of the wait.
- `mason task force` and Land now pass the pause, both for a queued task (a batch of its own,
  as before) and for a running batch whose members are all marked. They are the owner's
  explicit and later order. This keeps what a queued or running task did before. Land now still
  does not pass a freeze. A task that has not yet entered the queue waits in its step, marked
  or not, as before.
- A waiting batch gives up its wait, and queues its tasks again with their results kept, when
  it is abandoned, a member leaves or is forced, or an update is draining batches: a pause of
  hours must not block an update.
- A batch that has pushed is not touched: its post-land run, and a revert it decides on, go on.
  A pull request already in the host's merge queue is merged by the host. Candidate refs for CI
  and pull request branches are still pushed, since they are part of the checks.

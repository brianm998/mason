# 1460: re-dispatch a landing CI run that gets no runner, once

Status: accepted by this change, pending the owner's approval (`landing.rs` is a trust file) (s1470)

## Context

Landing batches waited more than 30 minutes on runs whose every job was queued with no runner. They raised `ci-stuck` (decision 1036), opened a diagnosis, and moved only when someone applied its advice to run the land step again.

## Decision

In `direct-ci` and `local-only-ci` landing, when a pending run's job picture has not changed for `[ci] stuck_after` and every workflow lists jobs that are all queued, the batch cancels the run, pushes the same commit to the next `mason/ci/<project>-b<batch>-<n>`, triggers it, deletes the old ref and keeps waiting. Once per batch. The batch note says so, from then on in every note the batch records. No alert is raised for this first stall, so no diagnosis starts for it.

A second stall of that kind raises the alert under `ci-stuck-outside:b<batch>` instead of `ci-stuck:b<batch>`. The diagnosis pass reads only the latter, so no session starts; the owner decides. A stall with any job running or finished keeps the old key and behaviour.

## Choices

- **The same commit, not a new one.** What CI tests stays exactly what lands, and a required check lands on the landed commit. But the GitHub adapter finds runs by commit, so the cancelled run would be listed beside the new one and read as red. `BuildSystemAdapter::disown` leaves the old branch's runs out of that commit's state. The default does nothing.
- **`timeout_s` is unchanged** and counts from the first push. A re-dispatch gets no extra time.
- **All queued is strict.** A run with no job detail, a workflow that lists no jobs (finished, or not yet expanded), or one job running or finished is not "no runner". A batch with one finished workflow and another starved is therefore not re-dispatched.
- **GitHub counts `waiting` and `pending` jobs as queued**, so a run held by an environment approval or a concurrency group for the whole `stuck_after` is re-dispatched once too.
- **A cancel that fails does not stop the re-dispatch**; the note gives the number cancelled.
- **The landing failure at `timeout_s` is unchanged**: it is classed as outside the code already, and still starts the diagnosis every landing failure starts (decision 1166). Only the diagnosis of the wait is withheld.
- Pull-request modes, debt runs and CI-job re-runs are not changed.

## Approval

The change adds one retry of a run that never started. It turns no red or missing verdict green. `disown` removes runs from a verdict only for a branch MASON itself abandoned; with no other run listed the state is pending, never green.

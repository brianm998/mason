# 3455: a release reruns only jobs GitHub says no runner took

**Context.** djukebox build 16 lost three of four macOS jobs to "The job was not acquired by Runner
of type hosted". The release gate already reruns such CI jobs (#2804); the release build did not.

**Decision.** The runner asks the provider why an ended run failed and reruns its failed jobs only
when every one of them never got a runner, for a time window (amended by task 3822, below; it was
at most twice per run, counted by GitHub's run attempt).
"Never got a runner" is `ci_infra::judge`'s reason **and** GitHub's "not acquired by Runner"
annotation: a job an owner cancels while it is queued has no steps either, and an unreadable
annotation means no rerun. A run GitHub calls `cancelled` for that reason alone counts as failed.

The rerun and cancel markers are entries of the build's run list (`auto-rerun`, `cancel-asked`,
`owner-retry`), because the record's notes keep only the last line.

**Rejected.** Judging by the missing steps alone (would rerun an owner's cancel made on GitHub);
rerunning a job that ran a step (it may already have uploaded).

## Amendment (task 3806, decision 3511)

"Every one of them never got a runner" is now "at least one of a run's failed jobs never got a
runner, and each other one is the job the train maps to `draft`". See 3511.

## Amendment (task 3822)

"At most twice per run" is replaced by a window: `[train.runner_wait] max_minutes` (default 720,
0 to 1440, 0 meaning none) from the build's first runnerless end, with pauses of 0, 5, 10, 20 and
then 30 minutes. GitHub dropped 10 `xcode-27` jobs across djukebox builds 16 and 17 and build 17
failed on attempt 3, while asking again does work. A late release is better than one that needs
the owner. What may be rerun is unchanged.

The window's start (`runner-wait-since`), a pause's end (`runner-wait-next`) and what the build
says (`runner-waiting`) are entries of the build's run list, like the rerun markers.

**Rejected.** A count of reruns (attempts fail after 21 to 64 minutes, so a count says little about
how long the build tries); a longer `timeout-minutes` (it does not lengthen GitHub's wait).

## Amendment (task 4333, decision 4055)

Beside a job that failed on its own, the runnerless jobs are now rerun alone, one job at a time,
at most twice each. A job that ran a step is still never rerun on its account. See 4055.

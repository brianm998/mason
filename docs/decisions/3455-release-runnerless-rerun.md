# 3455: a release reruns only jobs GitHub says no runner took

**Context.** djukebox build 16 lost three of four macOS jobs to "The job was not acquired by Runner
of type hosted". The release gate already reruns such CI jobs (#2804); the release build did not.

**Decision.** The runner asks the provider why an ended run failed and reruns its failed jobs only
when every one of them never got a runner, at most twice per run, counted by GitHub's run attempt.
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

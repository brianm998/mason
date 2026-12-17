# 2777: lift a base-red freeze on green CI; match fix tasks by whole names

Status: accepted (task 3005).

A freeze held landing nine hours after its cause was fixed, because its "fix" was an unrelated task whose title contained the word `build`, and nothing else cleared it.

## Decision

1. A failing name covers a task title only as a full test path or an exit-script id, as a whole name. Bare words match nothing.
2. The freeze reason records the commit and CI job globs (`[base-red <sha> ci=a|b]`); the ci-watch loop lifts the freeze when CI on a later base commit is green in those jobs. The fix task is left alone.

## Alternatives

- A new `commit` column on `freezes`: needs a protected migration for what a reason trailer carries.
- Lifting on a later green run of the suite itself: left out; CI jobs are the evidence the watcher already reads.

## Open

`windows-check` had no `ci_jobs`; this adds `["windows"]`, which also makes CI count that suite green for debts. The owner should confirm.

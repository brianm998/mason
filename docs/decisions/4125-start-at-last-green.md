# 4125: where work starts while develop does not build

Date: 2026-12-28. Status: accepted (owner's review of 2026-12-27). Task #4346. Builds on 4049.

## Decision

- When the base tip's verdict is red because a product does not compile or lint fails, a new task
  branch starts at the newest green commit the tip descends from.
- It starts at the tip in every other case: green, untested, red only in named tests, no green
  commit on record, or a green commit more than 50 commits behind.
- While the tip is red in the build, develop steps and their checks do not merge it into a branch,
  even when `run_check` asks for `merge_base`. The merge happens once a tip builds.
- A red fix always starts at the tip and takes it in: it has to see the break.
- The test step and landing run on the real base. Admission is unchanged.

## Why

An agent on a tip that does not build meets errors it did not cause and cannot run its checks.
Past 50 commits, the distance to merge later costs more than the break.

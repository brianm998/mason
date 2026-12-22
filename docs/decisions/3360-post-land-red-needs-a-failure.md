# 3360: a post-land red needs something that ran and failed

Decision (task #3552):

- A post-land run is red for a suite only when it names a test or script that ran and failed, or
  its build failed. Otherwise it is unfinished: run once more, noted on the batch, no hold, no task.
- A build failure names no test and still holds. The task text did not say so; without it a base
  that does not compile would admit work.
- When CI skipped a glob's jobs on every run of the newer base, the suites of the definition that
  list that glob run once on it. A job that ran and failed is still CI's answer.
- When the fix task is canceled or closed with no change, all the frozen suites run once on the
  base as it is, whether or not it moved and whatever CI says.
- A lift run proves a suite only if the suite passed. A green made by excusing a known red does
  not count: the red that holds is itself in the known-red ledger.

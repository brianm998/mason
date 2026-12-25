# 3636: A red full run is settled failure by failure

Date: 2026-12-25. Task 3818. Status: accepted.

## Decision

A project card stays red for a red full run only while a failure its record holds has not passed
since. When all have, the run reads `settled`: not red, never green. The release check, the update
channel `green:<branch>` and landing do not read it.

A failure is a named test or exit script, or a job whose log names none.

- A test counts as passed when `test_greens` holds it, with no red as new, on the tree of a develop
  commit (first parent) after the run's commit.
- A job counts when a later run of the same workflow, on such a commit, has the job green.
- When a fix task is known (the ledger's, else a task filed from the run that lists the failure),
  the commit must hold its merge. An open task, or a merge that cannot be found, lets nothing
  count. A canceled task, or one closed with no change, is owed no fix.
- A landed fix with no result and no ledger entry gets one, so the known-red rerun runs the test
  once on the tip. The workflow is not dispatched again.

## Why

A whole full run of this repository takes over eight hours and jobs are cut off at their limit, so
waiting for a green one kept the card red after everything was fixed.

## Trade-off

The record of passes is `test_greens` (pruned after 14 days) and not a second table: #3750's record
of the last pass was not landed. What has passed is kept in the CI watch's saved state. Jobs that
were cut off are only counted and named; they were not tested.

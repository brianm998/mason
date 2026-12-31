# XXXX: a landing batch is one flake sighting

Amends 0248. The number is not reserved yet.

## Context
A suite run for a landing batch has no task, so its flakes were recorded as task 0. The automatic
quarantine counts distinct tasks, so any number of batches counted as one and a test that flaked
only while landing was never quarantined: 14 tests had 2 to 6 such flakes in a week.

## Decision
- A batch's flakes are recorded under one of its tasks: the first active member when it first
  verifies (the first task it was formed with, if a run comes before that). It is kept in `meta`
  (`batch_flake_task:<batch>`), so later rounds, reruns, the split of its reds, a restart and a
  member being sent back do not change it. One batch counts once; `file_flaky` uses the same task.
- The batch's post-land, untested-landing and revert-check runs use the same task: they are the
  same landing, not a second sighting. A post-land run folded over several landings is one run,
  recorded under the newest one's.
- The id is used for the flake record only. The runs still belong to no task.
- Scheduled full runs, base checks, debt repayment, entry checks and post-land runs of pushes
  landing did not make keep task 0. Thresholds, the window and `own` (#2390) are unchanged.
- Old task-0 rows are not rewritten.

## Cost
Two batches that happen to be settled under the same task (it was sent back, or deferred, and led
the next batch too) count once. The halves of a divided batch are two batches and can count twice.
A task listed on a "flaky:" task may not be one whose change met the flake.

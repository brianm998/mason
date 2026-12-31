# Flakes seen while landing are counted by batch

Summary: a flaky test seen in a landing batch's runs is recorded under one of the batch's tasks, so three batches reach the automatic quarantine instead of counting as one.

## Cause

Batch runs recorded flakes as task 0 and the quarantine counts distinct tasks (decision XXXX).

## Built

- `autoquarantine::batch_flake_task` settles a batch's task once, in the store's `meta`.
- `suites::BatchCover::flake_task` carries it to the suite runs; only the flake record reads it.
- The post-land, untested-landing and revert-check runs of a batch use the same task.
- Tests that waited for "no post-land run owed" right after a landing, which is also true before
  the run is registered, now wait for its record too (`W::post_land_over`).

## Tests

`auto_quarantine`: three landing batches quarantine a flaky test; one batch that sees it in two
runs counts once; a batch keeps its task.

## Not verified

- Behaviour on the live daemon.
- Flakes on GitHub runners and nodes; macOS only.

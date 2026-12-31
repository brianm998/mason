# 3593: the base is asked before a batch's cause is searched for

Date: 2026-12-23. Task #3568.

## Context

A batch learned that a test was red at the base only when its own search happened to run the base.
Over 7 days, 66 of 210 red rows of mason batches ended without the base having been run.

## Decision

- A red that reproduced after triage, and that `knownred::known_at` does not hold, is run at the
  batch's base before the cause hunt: those tests alone, on any free runner.
- "Red at the base" means red there with the same first error (normalised) as in the batch. It goes
  into the ledger (`source = base`, `first_base`), gets one "<test> fails on <sha>" fix task and is
  excused. Another error is the batch's (#2387), recorded as `red_different` and not ledgered.
- Only a commit the base branch holds can be the base (#4902). At the unlanded tree of the batch
  ahead the red is excused for the stacked batch's members, with no ledger entry, flaky row or
  fix task.
- A test whose fix task is a member of the batch is not excused: that fix did not fix it.
- A test the base does not have counts as green there.
- A test the base run could not judge is run once more, then the search goes on with
  `base: unknown` in the note.
- Only red answers are shared between batches, through the ledger. A green one is not kept.
- The check runs even when the verify run's own base reading said green: that reading is one run,
  and a test that fails at the base only some of the time is the case this is for.

## Consequences

Each batch with a reproduced, unexplained red pays one targeted run (two when the first could not
judge) before its search starts.

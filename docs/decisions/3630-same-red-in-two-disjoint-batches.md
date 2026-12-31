# 3630: the same red in two batches with no task in common is red at the base

Date: 2026-12-25. Task #3569.

## Context

Red tests were kept per batch and nothing compared them. On 2026-12-21 two batches with no task in
common failed on one assertion and each searched for about 4 h before the ledger held it.

## Decision

- A reproduced red that the ledger does not hold is compared with those of other batches of the
  project from the last 24 h.
- It counts when the task sets are disjoint, one base is an ancestor of the other or they are the
  same, the suite and test are the same, and the normalised first error line is the same (or both
  runs gave none). Another first error does not count, and the batch note says so.
- It is then ledgered (`source = base`, `first_base` = the older base, the note naming both
  batches), one fix task is filed or joined, and both batches' records show it excused.
- A test a member of either batch was filed to fix is not excused.
- Only a commit the base branch holds can be the base (#4902): a sighting whose base is not one is
  neither kept nor compared.
- It does not wait for a base run: a test that fails at the base only some of the time reads green
  there, and that is the case that cost the most.

## Consequences

Two unrelated changes that break one test with one message would be excused. That is accepted: the
fix task is urgent, and the entry is lifted when a run passes the test.

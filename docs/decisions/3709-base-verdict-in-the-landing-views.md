# 3709 — Which base verdict a batch red is shown with

Date: 2026-12-25. Task #3572.

## Decision

The first that applies:

1. What the batch itself saw at the base: green, or a different failure.
2. The known-red ledger (quarantines and base entries, as landing reads it): "red at the base
   (ledger, fix #N)".
3. "red at the base", where the batch saw it red and no entry is left.
4. "known in another batch (#M)": another batch reproduced the same test within the last day.
5. "unknown at the base".

The ledger and the other batches are asked only for a batch that has not ended (the ledger also
for one it excused): what they hold later says nothing of what a finished batch knew.

The project line names the base branch ("develop red at ..."). A ledger entry counts for the
project it was seen in, else its fix task's, else every project whose definition has its suite
(an owner's or an automatic quarantine names neither).

## Cost

A green base reading wins over a flaky quarantine of the same test, though one green run does not
show the test is sound. "known in another batch" does not say the other batch failed the same way.

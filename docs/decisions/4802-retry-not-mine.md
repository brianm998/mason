# 4802: which of a cut run and a tampered batch is the task's

## Context

Tasks failed for a cut-off run or for a file a batch-mate's suite wrote, and the owner retried
them by hand. The owner approved the first rule below on 2027-01-01.

## Decision

- A test still running when a suite was cut at its limit gave no result. A cut red only in such
  tests is no red round (as decision 3834 for a cut with none). A test with a result before the
  cut is still red.
- In a tampered batch of several members, one whose commits change none of the dirty files is not
  blamed: it fails outside the code and the automatic retry takes it up. A member that changes
  one, a task alone in its batch, and a tamper that is only an extra commit fail as before.

## Trade-offs

- A test that hangs the suite by the task's own fault is run once more, and then ends as no
  result, not as a red round sent back to the agent.
- The writer of a file it does not itself change cannot be told from its batch-mates. The
  automatic retry's repeat check bounds the loop.

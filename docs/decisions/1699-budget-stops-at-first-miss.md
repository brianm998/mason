# 1699: the impact budget stops at the first extra that does not fit

## Cause

The test `budget_a_last_run_failure_jumps_the_queue` expected a later, cheaper extra to run after a miss. Decision 1667 says extras are added until the next one would pass the budget.

## Decision

Decision 1667 stands. The test was the part out of line, so the test changes and `Budget::split` does not.

## Verification

`cargo test -p mason-daemon --lib affected` and `bash scripts/exit/s1035.sh`.

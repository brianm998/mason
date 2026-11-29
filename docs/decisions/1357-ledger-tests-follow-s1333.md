# 1357: ledger tests follow s1333

Status: accepted.

## Context
Scheduler tests were written before s1333 gave every queue one rank order and an "ahead" clause on every wait.

## Decision
Fix the tests, not the scheduler. The stream uses the test step's priority; only the first wait is asserted exactly, later ones by prefix and "ahead".

## Consequences
- Dropping "ahead" for disk waits was rejected: it would change daemon and monitor output.

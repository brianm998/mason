# 1442: the paused-request wait test follows decision 1358

Status: accepted.

## Context
Tasks 1362 and 1363 landed together: 1362 made the test expect "; ahead: #2" (decision 1357), and 1363 stopped the sentence naming its blocker twice (decision 1358). `develop` was red on its own.

## Decision
Keep the scheduler as 1358 has it and fix the test: it asserts the whole sentence, with no "ahead" clause.

## Consequences
- Waits whose first request ahead is not the blocker keep the clause, as 1357 and 1358 both say.

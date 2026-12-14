# 2414: ledger re-runs are owed work, and a freeze never waits on nothing

Status: accepted (stage s2639, task #2655)

## Context

On 2026-12-13 landing was frozen about 8 hours by 21 known-red entries over `known_red_max = 20` although their fixes had landed: the re-runs that clear them died with the daemon restart that each urgent fix landing triggers.

## Decision

1. An entry whose fix task landed and which a re-run has not reopened owes a re-run. The sweep starts it; a restart loses nothing.
2. A dispatched re-run counts in `update_plan::Cost`; a queued one does not (it is resumed).
3. A `~ledger` exit-scripts re-run runs only the ledger's scripts and continues with scripts not run.
4. A freeze over the ceiling never stays with no fix named while an entry owes a re-run or is red with no open fix: while re-runs are owed landing is not held (the re-run costs no session); afterwards an urgent fix is filed at once, without the 7-day `LEDGER_STALE_MS`, linking the old task, and the freeze names it. Fixes are filed with owner trust so they are exempt from `[self] per_week`; the storm brake stays. An entry clears only on a passing run.

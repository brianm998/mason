# 3469: A coverage map refresh counts its pending tests

Status: accepted (task #3747). Extends 1655, 2412 and 2618.

## Problem
On 2026-12-22 the map held 1,710 measured and 6,641 pending tests. The run was sized by the stale
measured tests only, so it asked for too few runners, each stopped at its budget, and what it did
not reach became pending again. Pending tests always run when their binary is picked.

## Decision
- Size a run by stale plus pending tests, in measured seconds where known.
- Mark tests that cannot be measured apart from tests not reached.
- Measure the longest waiting first; a lost shard loses no entry that still holds.
- With more than 300 tests left, the next run is due at once, in the background (maintenance) class.

## What it does not change
Selection (`affected.rs`) is unchanged: every pending test, marked or not, runs with a pick of its
binary, and a test never measured still runs (#2858). `keep_prior` restores an entry only under the
checks `carry` applies, and drops one that started a binary whenever any source file changed.

## Consequences
More runner minutes on the map until the list is empty. With no progress and many tests pending, the
hourly pass and every landing start another run; the `covmap-pending` alert says so.

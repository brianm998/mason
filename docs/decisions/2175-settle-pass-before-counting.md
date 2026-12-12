# 2175: Settle the first pass before counting passes in the per-tick test

Status: accepted.

The test counts only the passes its own five ticks cause: it waits for the broker's first pass to finish before reading the base, and for each tick's pass to finish before the next expiry. The bound `n <= ticks` stays.
Alternative: raise the bound; rejected, it would hide a real regression to one pass per waiter.
Alternative: delete the count; rejected, it is the point of the test.
Alternative: make passes non-racy in the broker; rejected, the broker behaviour is correct and the race is in the test's sequencing.

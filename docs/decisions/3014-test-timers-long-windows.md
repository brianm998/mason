# 3014: list the long windows, do not shorten them

Decision: add the three files to `LONG_WINDOWS` with a reason each.
Why: each relies on its long window (a batch that must fill by count, or no task
landing at all), so shortening it would change what it tests.

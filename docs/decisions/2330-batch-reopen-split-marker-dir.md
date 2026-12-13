# 2330: batch_reopen_split marker directory

Decision: each run of the test creates its own unique temp directory (removed on drop) for the
marker file.

Why: a path derived from the pid can collide with a stale file of an earlier run. Cleaning it at
the start of the test was rejected: it would race with another run that has the same pid and
path. A unique directory has no earlier state to clean.

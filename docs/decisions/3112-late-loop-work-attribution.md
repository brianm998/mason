# 3112: late-loop work attribution

Decision: the work named in a `daemon:late-loop` finding is the work marked on the loop thread during the stall. A mark from another thread, or older than the stall window, is reported as `unknown`.

Supersedes the "last work marked" wording of 3073 for the label rule only.

## Why
One global label was set by any thread, so the disk probe (on the blocking pool) was blamed for stalls it could not have caused.

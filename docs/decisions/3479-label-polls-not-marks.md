# 3479: a stall is named by the slow poll, not by the last mark

A current-thread loop runs the watchdog only after the blocking poll has ended, so the last mark
set is that of whatever ran last. Each labelled poll is therefore timed, and only a poll of at
least `stall_threshold` can name a stall. Nested wrappers give the innermost slow one.

The wrapper boxes its future, which keeps it free of `unsafe` at one allocation per task or
request.

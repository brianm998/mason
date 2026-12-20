# 3109: A GitHub run polled long ago is not live

Decision: an open GitHub run whose last successful poll is `POLL_STALE_MS` (15 min) or more old
no longer counts as live (`remote_runs::running_of`). The restart guard then lets `restart_round`
and `release_holder` through, health raises `remote-run-poll-stale:<task>` naming the run and the
poll age, and the never-polled sweep cancels the run on GitHub and restarts the test step once per
retry window. 15 min sits above the 10-min poll backoff cap, so a run polled on schedule never
reaches it. Node runs are unchanged. Alternative (a longer limit) was rejected: #3290 sat 28 min
unpolled while its log was silent 35 min.

The cause of #3290's 28-min gap is not verified. A failed poll now records its error and time on
the run, and `open_of` shows "last poll failed N min ago: <msg>", so the next one explains itself.

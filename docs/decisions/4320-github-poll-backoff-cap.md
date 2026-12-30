# 4320: A GitHub run's poll is capped at 10 min, and the run's entry follows its attempts

Decision: the poll of a GitHub run never waits longer than `remote::RUN_POLL_MAX_BACKOFF_S`
(600 s) between looks, after a permanent error, an outage or a budget-stretched interval. That is
below `remote_runs::POLL_STALE_MS` (15 min), and a const assertion keeps it so. A rate limit's own
`retry_after` is still waited out: GitHub said how long.

This corrects decision 3109, which said a 10-min backoff cap was in force. The run poller used the
`Poller` default of 3600 s, and a budget-stretched interval could reach 1800 s.

A retry (`-r1`), a shard rerun (`-s1`) or a later wave (`-w2`) has its own record. The registry
entry, made once for the first id, now moves to the record being watched (`remote_runs::follow`).
When a watch ends and the entry stays open, the entry keeps why (`remote_runs::gave_up`) and
`open_of` shows it until a poll succeeds.

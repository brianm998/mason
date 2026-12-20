# 3104: redispatch a silent test step; retry it without --restart

Decision: a waiting registry entry with no broker request behind it for twice `stuck_min_ms` is
not a wait. The step then counts as silent and the sweep restarts it once. The owner may retry
such a step (silent past `stuck_min_ms`) without `--restart`. Automated actors are unchanged.

Why: after a restart a dead attempt's entry kept the step "queued" for hours. Twice the limit
keeps the existing rule that a young wait is left alone.

Not decided here: releasing adopted holds of a superseded attempt (see s3351).

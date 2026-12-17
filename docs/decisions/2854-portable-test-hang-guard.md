# 2854: hang guard in step-host portable tests

Decision: bound each read loop at 30 s through `next_event_until`, and fail with the
partial output. Rejected: fixing the race blind; the evidence of what is missing comes
first. Follow-up: read the daemon log for the quarantine skips.

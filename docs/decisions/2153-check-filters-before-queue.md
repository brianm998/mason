# 2153: run_check resolves `tests` filters before it queues

Status: accepted.

Filters are matched against the worktree's own `#[test]` fns and exit script ids, leniently, before a compile slot is taken. Unmatched filters get an immediate NOT GREEN with nearest names; no gate weakens, since a no-match was already NOT GREEN.
Alternative: the coverage map as the only source; rejected because it lacks tests the task adds. Macro-generated tests are the known blind spot.

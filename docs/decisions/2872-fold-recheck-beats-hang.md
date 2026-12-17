# 2872: Bound fold_recheck_beats by one deadline

Decision: the test body shares one 900 s budget across its waits instead of separate
floors of 900 s each, so a stalled run fails with a message well before the runner's
3600 s limit. Nothing is deleted or weakened.

Rejected: a daemon-side change (`batch_progress.rs`), because the cause is unproven and
the path is PROTECTED.

Not verified: the root cause; see docs/stages/s3119.md.

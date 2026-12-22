# 3345: a default latest start for the nightly full test

Decision: an `at` full-CI schedule without `max_defer` starts at most 3 h after it fell due, and
debt-held gha units do not count as in use for its start check. Reason: a busy pool (partly the
debt share) deferred the nightly forever; it had not run since 2026-12-15. An explicit
`max_defer` wins; a `when_quiet`-only schedule is unchanged. No protected file touched.

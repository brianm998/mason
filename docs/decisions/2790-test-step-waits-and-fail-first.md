# 2790: the rest of a round does not rerun what fail-first ran green

Decision: when the fail-first phase ends green, the rest of the pick skips the tests that phase ran, using the suite's `skip` template with `{skips}`. Without such a template, or when the first phase is not green, the rest runs the whole pick as before.

- Why: fail-first ran up to 20 tests, then the full pick ran them again in the same tree (run.rs `run_phases`). `fail-first` summed 4,013 min over 2026-12-06..16.
- `min_tests` of the rest is lowered by the skipped count, so a rest run that matched too few tests is still red.
- Known-red skips are kept: the names are baked into the copy's template.
- Not decided here: the wait by resource and holder (needs a `step_phases` column, a migration that waits for the owner), and the p50 under 20 min / p90 under 45 min goal.
- Not verified: the live saving; that any project suite has a `{skips}` template; behaviour on the live queue.

# 3230: a mass flake is a shard failure

Task 3433. A rerun that turns more than 20 tests green (or every flaky test of one binary, at
least 5) is recorded as one `shard_flake` health row (suite, binary, count, first test) and
never as per-test flaky rows, so auto-quarantine is not fed. Two such rows for one binary in a
day file a `shard_flake_repeat` bug. A one-shot cleanup at daemon start deletes flaky rows of
a step run (same task and suite within one minute) holding more than 20 rows.
`crates/daemon/src/suites/mod.rs` is protected: owner approval needed.

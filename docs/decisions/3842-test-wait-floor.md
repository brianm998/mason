# 3842: the daemon tests' wait floor is 540 s in suites and CI (task #3981)

Decision: every suite in `.mason/mason.toml` that runs the daemon's tests, and `ci.yml`, sets
`MASON_TEST_MIN_WAIT_S=540`. A value already set is kept, so the ledger's 120 s still applies.
The default in the test code stays 900 s, for a `cargo test` run by hand.

Why: a wait that can never succeed sat out 15 minutes, and two in one test binary passed the
binary's 1,500 s limit. Two waits of 540 s stay under it.

Why 540 and not 300: the task asked for the smallest round value above the tests that pass after
more than 200 s, but under 600 s. Some tests pass after far more than 600 s (see stage note
s4091), so the cap decides: 540 is nine minutes, the round value under it.

Not a limit on progress: the floor only raises a wait's own bound (`secs.max(floor)`), so a wait
that asks for longer keeps it, and a test made of many short waits is not bounded by it.

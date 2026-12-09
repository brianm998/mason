# 1950: the exit-beside flake is a hang in the test step; the failure now shows the broker

- The flake is not one of the test's assertions: the task never lands. The test step starts and runs nothing.
- The test's failure message now carries the broker's waiters and holders (`describe_task`), so the next red names what the test step waits for.
- No assertion is weakened; `suites.rs` (protected) is not changed until the holder is known.

# 2559: narrowing fixture isolation

Decision: isolate the narrowing test fixture from machine git config and the clock, and drop the
wall-clock `--since` from `landed_tasks`. The cause of the flake is a hypothesis (no log was
available); both removed dependencies could change the exact commit list the test asserts.
The test stays quarantined on probation until it has passed in 20 later runs.

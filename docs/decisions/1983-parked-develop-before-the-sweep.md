# 1983: wait for the parked develop step before the sweep

Decision: the test waits for the develop step to be parked on the held account and for the explore job to end, rather than changing the sweep.

Why: the race is in the test's setup. The sweep reads the live job map, so the test must start it from a settled state. Waiting on state keeps the test free of timing assertions.

Not verified: no reproduction of the flake.

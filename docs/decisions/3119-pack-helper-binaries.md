# 3119: pack the helper binaries whatever the pick

Decision: the build job's pack always includes the helper binaries listed in `scripts/lib/test-helpers.txt`
when the pick can run the daemon's or adapters' tests, and a missing one fails the build job by name. If a
pack still reaches the shards without one, all-failures-are-the-missing-helper panic is an infrastructure
verdict. Alternative rejected: have `helper_path` build it itself on GitHub (recompiles per shard).
Never passes a test that ran and failed: the verdict needs the panic in every failed test's own section.

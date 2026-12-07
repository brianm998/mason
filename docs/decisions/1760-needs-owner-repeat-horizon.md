# 1760: a timed-out needs_owner session holds its keys for 12 hours

Decision: an unchanged finding is not asked about again for 12 hours
(`health_repeat::REPEAT_MS`) after a `needs_owner` session on it timed out. "Unchanged" compares
severity, summary and evidence with digit runs folded, because ages in summaries grow every
check. Cost: a real change that only alters numbers is not seen until the horizon ends.

The horizon is a constant, not a `[health]` key: a new `HealthCfg` field changes a struct that
every daemon start builds, and the test step then selects every daemon integration test, which
ran past the suite's 60-minute limit twice. The logic lives in its own module,
`crates/daemon/src/health_repeat.rs`, as pure functions over health-log rows, for the same
reason. A key can be added later if the owner wants to tune it.

No gate, budget or verdict logic changed.

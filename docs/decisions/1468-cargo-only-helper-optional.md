# 1468: a missing cargo-only helper is a no-op

Task #1474.

## Decision

When exit scripts run beside the cargo suite, the daemon runs `scripts/cargo-only.sh run` after the suite only if that file exists. Without it the suite's status is the cargo run's own.

## Why

The helper is how this repository answers `# mason: cargo-only` scripts from the cargo run. A project with `cargo-workspace` and `exit-scripts` suites need not have it, and treating its absence as a failure made every such cargo run red. With no helper no `cargo-only/` result is printed, so the exit runner is told of no passed script and none is skipped on its account.

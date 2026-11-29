# 1344: map the seed rule files in [impact]

Decision: map `.mason/rules/**` to `cargo-workspace` rather than exclude it from `unmapped_report`.

The files are real inputs to the daemon's rules tests, so a change to them should run those tests. An exclusion would weaken the gate. `.mason/mason.toml` stays unmapped on purpose.

Trust: `.mason/**` is PROTECTED. The owner approves this edit to `.mason/mason.toml`.

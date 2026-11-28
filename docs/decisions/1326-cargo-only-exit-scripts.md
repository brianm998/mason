# 1326: cargo-only exit scripts are answered from the cargo suite's run

Status: approved by the owner on 2026-11-27 (pipeline-health review, #1281). Touches protected `scripts/exit/**`, `scripts/run-exit-scripts.sh` neighbours, `crates/daemon/src/suites.rs`.

Decision:

- A script whose only work is `cargo test` lines is marked `# mason: cargo-only`. A guard (`scripts/check-exit-guards.sh`, via `scripts/cargo-only.sh`) keeps the mark true.
- In a check and in the test step, when exit scripts run beside the cargo suite, that suite's run also runs the marked, selected scripts' cargo lines, and the script reports PASS from the result (`PASS sNNN (from cargo-workspace)`); a failing or no-test result fails the cargo run. A script not answered that way runs whole.
- Landing's exit tier and nightly CI run every script whole.

Consequences:

- Each of those tests runs once per check instead of twice. A change that selects many marked scripts runs their cargo lines serially in the cargo run.
- A script's cargo lines are not filtered by `MASON_TESTS_ALREADY_RAN` any more for marked scripts: that variable still applies to the scripts that opt in by hand (decision 1251).

Rejected: adding the lines to the cargo suite's template (a narrowed run appends its filters to the template's end), and a sibling suite (its result would not be the cargo suite's).

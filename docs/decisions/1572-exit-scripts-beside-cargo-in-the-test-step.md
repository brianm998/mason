# 1572: exit scripts start beside the cargo suite in a test step

A test step that selects both `cargo-workspace` and an exit-scripts suite used to run them one after the other, so its time was the sum. Now, when the cargo suite is about to run (not proven, not carried), the step starts the exit-scripts run on its own lease at the same time (`exit_beside`, `run_exit_beside`, `run_beside` in `crates/daemon/src/suites.rs`).

- The exit run gets `MASON_TESTS_ALREADY_RAN=1` from the start. This stays sound because the step's verdict is green only if cargo-workspace is green too: a script that skipped its `cargo test` lines is covered by that run, and a red cargo run makes the step red whatever the exit run said. When cargo ends red, the exit run is stopped (`Who.stop`, its check says `Gone`).
- Scripts marked `# mason: cargo-only` are not run by it (`MASON_CARGO_ONLY_DEFER=1`: the runner prints `PASS sNNN (deferred to cargo-workspace)`). When cargo ends, `settle_beside` turns each into `(from cargo-workspace)` if the cargo run printed `test cargo-only/sNNN ... ok`, otherwise into a failure; the exit result is then red.
- Reds, notes, debts and the order of outcomes are unchanged: the beside result waits in `side` and the loop takes it at exit-scripts' turn.
- Left to the serial path as before: exit-scripts that are carried, narrowed to groups, proven, built first, or have a rerun; a cargo suite that is proven or carried.
- Difference from the serial run: a marked script the cargo run left out (its time budget) used to run whole in the exit run; it is now a failure, not a second run.

## Amendment (2026-12-03): a script the cargo run did not answer

A deferred script that the cargo run did not pass was counted as failed. When the cargo-only lines
ran past their budget (#1470) the cargo run stayed green, nobody ran those scripts, and the task was
sent back (#1568, 28 scripts). Now the exit suite is run again after the cargo suite, which runs
them. A run with deferred scripts also records no proof for the tree until every one is answered:
before, it did, so a later round on the same tree could reuse a green that never ran them.

This changes how a gate reaches its verdict; the owner approved it. The cost is a second exit run in
the rounds where it happens.

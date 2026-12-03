# 1576: cargo-only lines reuse the main run's passes and the suite's cargo arguments

In #1574 the cargo-only extras ran 13 daemon `it` tests again for 700 s although the whole `it` had just passed, and their cargo calls rebuilt ring, rustls and mason-daemon.

- `with_cargo_only` (crates/daemon/src/suites.rs) now copies the main run's stdout to a temp file (`tee`; the status goes through a second file, since a pipe loses it, and counts as red if never written) and gives it to `scripts/cargo-only.sh run` as `MASON_CARGO_ONLY_RUN_LOG`.
- A line whose filters each match a `test NAME ... ok` in that log, and match no `FAILED`/`ignored` test there, prints no cargo call; its script gets `test cargo-only/sNNN ... ok` as before. Why that is sound: the same tree ran the same test name in the same run, and a passing test answers the line's question whether it ran from the line or from the whole binary. Limit: matching is by name substring, not by binary, so a filter that also names tests in a binary the main run did not run can be answered wrongly; lines without filters, or with a filter nothing matched, always run.
- Lines that still run get `MASON_CARGO_ONLY_CARGO_ARGS` (the suite's `--config 'target."cfg(unix)".runner=...'`) right after `cargo test`, to share the suite's build. The target dir comes from the environment the step already gives both.
- `with_cargo_only` is in PROTECTED: owner approval is needed.

Not verified: a real run showing no second `Running tests/it/main.rs`; that the extra `--config` makes the build fully shared (only the arguments were matched to the suite's command).

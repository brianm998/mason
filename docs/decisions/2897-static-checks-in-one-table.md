# 2897: static text checks live in one table, run by one Rust test

Decision: A check that a source file, config or workflow contains (or must not contain) a string, or that a file exists, is a row of `docs/exit-scripts/lint.toml`, run by `crates/daemon/tests/it/exit_lint.rs`, not an exit script. It costs no shell and the test names are `exit_lint::<id>`. The table is read from the base (`MASON_GATES` when set) and both files are PROTECTED. A new stage adds a row, not a `scripts/exit/sNNNN.sh`, for such a check.

Why: 263 scripts were static greps costing about 3.3k s per nightly, many of them word checks on stage notes. A stage note and a decision record are records, not behaviour, so checks that they contain a phrase are dropped; `scripts/check-stage-notes.sh` holds the note format.

## Consequences

Every row has a `reason`, and a mutation test proves each row can fail. Rows that cannot be said as contain / not contain / exists stay shell or become cargo tests.

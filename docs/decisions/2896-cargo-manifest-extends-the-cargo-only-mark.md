# 2896: A manifest of cargo rows extends the cargo-only mark to mixed scripts

Decision: the `# mason: cargo-only` mark of #1281 (a script that is only `cargo test` lines is answered from
the cargo-workspace run) is extended to the cargo lines of scripts that also do other work. Those lines move
to `docs/exit-scripts/cargo-manifest.txt`, rows `sNNNN <package> <target> <filter>`, and
`scripts/cargo-only.sh manifest` answers each row from the cargo run's log by the same rule as the mark
(`covered_by_run`: every filter matches a `test NAME ... ok` line and no failed or ignored one). A row with
no such line is `MASON-CARGO-ONLY sNNNN FAILED (manifest row ... matched no passing test)`, never a pass.
With no log the row runs once through `cargo`. A script's verdict is its remaining lines plus its rows.

The manifest and `cargo-manifest-retired.txt` (ids of deleted scripts whose rows still run) are in
`PROTECTED` and are read from the base commit with the scripts that read them.

Alternatives: a mark per line inside the script (still one file read per script, and the line stays in the
script that the whole nightly runs); leaving the lines (10 hours a nightly for tests the workspace run
already makes). Known limit, the same as the mark's: the log names tests without their package, so a row
is matched by name only; a test of the same name in another package would answer it.

See docs/stages/s3143.md for what was not verified.

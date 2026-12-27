# 3490: an end-to-end exit script repeats no cargo test without a listed reason

Status: proposed, 2026-12-22 (#3798)

## Context
End-to-end scripts ended with `cargo test` lines that the cargo-workspace suite runs in the same
landing round. The shortcuts (`MASON_TESTS_ALREADY_RAN`, `MASON_CARGO_RUN_LOG`) are not set at a
landing on a node or GitHub.

## Decision
The lines are removed rather than guarded. An `e2e` census row may name a cargo test only if
`docs/exit-scripts/kept-cargo-lines.tsv` lists the script with a reason (the #3786 scripts aside);
`exit_census::an_end_to_end_script_names_a_cargo_test_only_with_a_reason_to_keep_it` checks it.

## Consequences
Running such a script alone no longer runs the crate tests. s1032 is gone, and with it the repeated
s13 runs under CPU load.

# 2657: an exit script whose `cargo test` call runs no test is red

Status: approved by the owner (verdict logic in `scripts/run-exit-scripts.sh`,
`scripts/run-changed-exit-scripts.sh` and `scripts/cargo-only.sh`, all protected).
Amends the exit-runner rule that a script's exit code is its verdict.

**Decision.**

1. *A shim, not a parse.* `scripts/cargo-only.sh shim DIR` writes an executable `cargo` into DIR.
   For `cargo [+toolchain] test ...` without `--no-run`, `--list`, `--help` or `--version`, it
   runs the real cargo (`MASON_REAL_CARGO`), copies the output through, and adds up the
   `test result: ok. N passed` lines. A call that exited 0 with a total of 0 prints
   `MASON-VACUOUS: cargo test <args> ran no test` and exits 3. Every other call passes through
   unchanged, and a failing call keeps cargo's own status.
2. *Both runners.* `run-exit-scripts.sh` and `run-changed-exit-scripts.sh` write the shim once,
   put it first on `PATH` for the scripts and remove it in their `trap`. It covers every cargo
   line however the script wraps it. The script fails normally, and `cause_of` names the
   `MASON-VACUOUS` line.
3. *Five scripts that tested nothing* (s233, s1000, s1602, s804, s2767) now name tests that
   exist. s233 and s1000 never matched a test: `hosted::run_of_tests` and
   `tiermap::tests::diagnose_*` were added. s804 and s1602 named tests removed with the
   narrowing gate (9a8728e292); `nightly_no_narrow_gate::*` replaces them. s2767 now names
   `resolve::tests::the_same_census_key_keeps_one_row_the_tasks` and
   `census_rows_from_two_branches_merge_under_one_header`.

Not verified here: the scripts and the new `it` module ran only through `run_check`.

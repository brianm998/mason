<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3480: Delete the exit scripts that only run cargo tests in loops or wrappers

Date: 2026-12-22. Task #3790. The owner approved the removal on that date, on the terms of the task.

## Decision

149 of the 171 remaining `cargo-manifest` exit scripts are deleted. A script was deleted only when
each of its cargo filters matches a test the cargo-workspace run of CI run 50953414719 executed
(names taken per package and target from the job logs, not guessed from the source) and the test
still exists on the tree. A loop that repeats a test is not a reason to keep a script: new tests
are repeated by the pipeline, and flaky ones go to the known-red ledger.
`docs/exit-scripts/deleted-cargo-only.tsv` lists each script, its cargo lines and every loop.

A script stays when it also asserts something no cargo test covers (a grep, clippy, a repository
guard script) or when another script runs it. `docs/exit-scripts/kept-cargo-manifest.tsv` names the
22 kept scripts with the reason and the census class of each; `exit-census.py` takes the class from
that file, and `exit_no_wrappers::no_cargo_only_script_stays_unless_the_kept_list_names_it` refuses
any other `cargo-manifest` row.

`cargo fmt --check` counts as covered (`ci_gates::workspace_is_fmt_clean`). Clippy does not: no
cargo test runs it, although the test step and landing do.

## Not chosen

- Trimming the cargo lines out of the kept scripts: it edits gates the task did not ask to change.
- Turning the greps into cargo tests: #3751 owns the text classes.
- Deleting `s69` and its caller `s1187`: `s1187` is a wrapper, which #3751 owns.

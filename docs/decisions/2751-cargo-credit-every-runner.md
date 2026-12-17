# 2751: Answer cargo lines from the cargo-workspace run in every exit-script runner

Decisions 1281 and 1584 credit a `# mason: cargo-only` script from the cargo suite's run, but only
in a test step that runs beside it. Landing, the nightly and GitHub shards ran the same tests again,
and mixed scripts (cargo lines plus other checks) always ran their cargo lines.

Rule: `MASON_CARGO_RUN_LOG` names a file of libtest lines (`test NAME ... ok|FAILED|ignored`) of a
cargo-workspace run on this very tree. Both runners (`run-exit-scripts.sh`,
`run-changed-exit-scripts.sh`) accept it only when the file exists and is non-empty.

- A valid marked script whose every cargo line is covered prints `PASS sN (from cargo-workspace)` and
  does not run. A line is covered when it has filters, each filter matches an `ok` name (a filter that
  matches nothing is never covered), and none matches a `FAILED` or `ignored` name.
- Any other script runs. Its single `cargo test` calls with covered filters are answered by the
  `cargo` shim, which prints the matching `ok` lines and one `test result: ok. N passed` line. Calls
  with no filter, a libtest flag after `--`, `--no-run`/`--list`, or an uncovered filter run for real.
- The runners do not pass `MASON_CARGO_RUN_LOG` on; the shim gets its own copy
  (`MASON_CARGO_SHIM_LOG`), so a script that drives a runner does not inherit the credit.
- Landing: `run_over` writes the names of the round's cargo-workspace run to the batch's log
  directory when it passed, and gives the file to the exit tier's suites that run on this machine. A
  red, reused or absent run gives none. A narrowed run lists only the names it ran, so the other
  lines run for real. A log of another tree is never passed.
- CI: the `test` legs keep their libtest output as artifacts; the Linux `exit-scripts` shards wait
  for `test` and read the four Linux artifacts as one file. A missing artifact leaves the scripts
  whole. The macOS exit legs get no log.

`MASON_CARGO_ONLY_PASSED` and `MASON_CARGO_ONLY_DEFER` stay as they are for the test step.

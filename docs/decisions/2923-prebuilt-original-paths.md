# 2923: place prebuilt files at their original absolute paths

Summary: shard runners put the shipped executables at the build job's absolute target paths rather than patching every test that uses `CARGO_BIN_EXE_*`.

## Decision

The manifest records the target root; loading it places each file at `<root>/<rel>` as well as under
the artifact directory. The root must equal the shard's own target directory, else nothing is placed (decision 4172: the shard builds for itself).

## Why

`env!("CARGO_BIN_EXE_<name>")` is fixed at compile time, so it cannot be redirected by an
environment variable the way `MASON_PREBUILT_BINS` is for `bin()` and `step_host_bin()`. Both jobs
check out at the same path and link the same target directory, so recreating the paths is exact and
needs no change to the many tests that use the macro.

## Not done

Rewriting the tests to read a runtime variable: many files, and any new use of the macro would
break again.

## Addendum (same day)

The build-once path applies only to `test-shard.py` splits. Other split suites, such as exit-scripts, neither build in the build job nor read `MASON_PREBUILT`; they run their own shard command (s3170, follow-up).

# 4037: profiles of started commands, and how long a measured test may run here

## Decision

- **The profile path goes on under the coverage job only.** With `MASON_COVMAP` set,
  `LLVM_PROFILE_FILE` is handed to commands started with a clean environment (`clean_env`, the
  agents' `sanitized_env_for`, a node's `job_env`, the conflict resolver, the opencode version
  probe). A normal run passes nothing new. No ignore rule for `*.profraw`, and the
  uncommitted-files gate is unchanged.
- **A run on this machine stops a test at 300 s** (`LOCAL_TEST_LIMIT_SECS`). A test that last took
  more than 150 s under coverage keeps 900 s. A run on GitHub or a node keeps 900 s for all.
  A test stopped this way stays pending, as before.

## Why 300 s

In the map of 2026-12-27, 8,698 tests had a recorded time: half ended within 11 s, 99 % within
56 s, 99.9 % within 93 s. Five took more than 150 s (171, 208, 289, 359, 726 s), and they keep the
long limit. The times include waiting for a shared test world.

## Trade-off

A test with no recorded time (new, or after a map was lost) gets 300 s. If it really needs more, it
is stopped on every local run and stays pending, which selection always runs; the log names it
(`stopped <test>: over the per-test limit of 300 s, killed`). A run on GitHub or a node records its
time, and the long limit follows from then on. A test that waits for a world behind hung tests can
also be stopped; it is measured by a later run.

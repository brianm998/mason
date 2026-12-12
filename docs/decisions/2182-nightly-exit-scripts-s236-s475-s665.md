# 2182: nightly exit scripts s236, s475 and s665 follow the current rules

Status: accepted (task 2383; stage s2407).

## Decision

1. New daemon integration tests are modules of `crates/daemon/tests/it/`, never new top-level
   files; the cap of 24 test executables for `mason-daemon` (s475) stays. A file stays a target of
   its own only when it sets process-wide state (environment, working directory, process counts)
   or is listed in `.mason/serial-tests.txt`.
2. A change to a file outside a crate's `src/` runs the binaries it can reach whole, with the
   reason printed (decision 1656 rule 6). The text-match rule of decision 0658 is gone; s665
   asserts the current rule.
3. A develop step's `mason run` ranks as a debt (#1955): a task's priority cannot move it. s236
   tests the priority change on test-step requests, which rank by priority (decision 1323).

## Not verified

The six moved files were run only in the `it` executable on GitHub (ubuntu-latest); not on macOS.

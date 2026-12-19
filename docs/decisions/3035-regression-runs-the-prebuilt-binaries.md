# 3035: the regression suite runs the binaries its one prebuild made

Decision: the regression script runs the test binaries its one `--no-run` build made, and streams output.

Status: accepted (task #3232). Amends 2989.

## Problem

`scripts/run-regression-tests.sh` built every target with one `cargo test --no-run -p A -p B ...`,
then ran each group with `cargo test -p X --test y`. Cargo resolves features for the packages named
on each call, so the one-package runs differ from the many-package prebuild and recompile
`mason-daemon` and its dependents per group (1.5-2 min each). The prebuild also printed nothing and
a group's output was held until the group ended, so the job log sat still for 10-20 minutes.

## Decision

Build once with `--no-run --message-format=json` and execute the test executables named in the
`compiler-artifact` lines (`profile.test`, `executable`) directly, one group per binary, from the
package directory with `CARGO_MANIFEST_DIR`, `CARGO_PKG_NAME` and `CARGO_CRATE_NAME` set. No cargo
call after the prebuild can compile. The alternative (every group through one `cargo test` naming
the same `-p` set) was rejected: a whole-target line would then run that target in every named
package, not only its own.

Cargo's own progress (stderr) streams during the prebuild; each group's output is `tee`d as the
binary produces it and a copy is kept for the failure summary. The `regression_line_N ... FAILED`
contract is unchanged, and a group whose binary was not built fails by that name.
`[suite.regression] timeout` goes back to 20m.

## Not verified

Run against a stub `cargo` only (`regression_script` tests); not against a real batch, so whether
20m is enough is untested. Doc-tests are not run (they were not before). Other `CARGO_*` runtime
variables `cargo test` sets are not replicated; none of the listed tests were checked for them.

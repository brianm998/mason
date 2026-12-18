# 2898: one shared harness for the end-to-end exit scripts

Status: accepted (owner approval of the protected files is part of landing).

## Context

About 150 exit scripts repeat a 70-line daemon setup and a `cargo build -q --workspace --bins`
that every shard runs once per script, and 184 contain a fixed `sleep`. Fixed sleeps are slow when
things are ready and wrong when the machine is busy.

## Decision

`scripts/lib/e2e.sh` is the one place for the temporary root and its trap, the build (once per tree
and argument list, behind a stamp and a lock directory), the bare origin and clone, the daemon start
and `wait_for` with a deadline. A converted script sources it and has no `sleep`; a wait for
something that must not happen waits on an event the script can read instead. The file is a gate
(`PROTECTED`, "gates: exit-test harness"). Scripts convert where measurement justifies it, listed in
`docs/stages/s3145.md`, which `exit_e2e_lib.rs` scans. Scenarios that are a cargo test in disguise
move to `crates/daemon/tests/it/` only with the owner's approval of each replacement.

## Consequences

The stamp key covers HEAD, the diff and untracked names, not environment or toolchain; a build that
depends on those must pass them as arguments or delete the stamp.

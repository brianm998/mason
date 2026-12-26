# 3518: client-only tasks pass a Rust red fix

## Decision

While the red lane is on, a waiting task may form a batch or land alone beside it when it is in the
clients lane; every fix holding the lane is in the Rust lane with known files; they share no file,
and no suite but `guards`; and none of the task's suites is red at the base. Otherwise it waits.

## Why

A Rust red held Swift and Kotlin work for as long as its fix took to land, though such a batch
runs no cargo suite and cannot block the fix.

## Consequences

- A batch of client tasks is recorded in the clients lane, in and outside the red lane, so it uses
  that lane's own `parallel` slot, as #2736 intended.
- Stacking is per lane unless files are shared.
- The red pause at admission, freezes, land-now and force marks are unchanged.

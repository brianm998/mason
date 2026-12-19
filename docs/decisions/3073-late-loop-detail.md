# 3073: the late row carries the worst stall and the last marked work

Decision: the `late` health row's detail is `<count> worst_ms=<ms> work=<label>`.

Status: accepted (task #3234).

## Problem

The finding "the event loop woke late N times" gave no duration and no hint of the work involved.

## Decision

The worst stall since the previous row is kept with the last label set by `Daemon::mark_work`.
The label is the last work marked, not proof of the blocker: the watchdog cannot see what blocked
the loop. Old rows (a bare count) read as worst 0 and add no evidence. The alternative of a new
row kind was rejected: the `late` count logic stays as it is.

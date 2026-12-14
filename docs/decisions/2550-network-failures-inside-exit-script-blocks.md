# 2550: network failures inside exit-script blocks are not reds

Decision: a failing test whose own captured block (exit scripts: the `    | ` lines under `FAIL name`) shows an unreachable-network line is never put in the known-red ledger and gets no fix task. If at least half of a run's failures are such, none is recorded and the outage is noted once. Reason: the 2026-12-13 outage filed ten fix tasks that were cancelled by hand. A refused credential still counts as real.

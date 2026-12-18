# 2927: a check's quick suites run in lanes

Summary: `run_check` requests suites that have no build, and are neither the cargo suite nor the exit scripts, side by side, four runs at most.

## Decision

Those suites are shared out over up to `CHECK_LANES - (lanes the cargo and exit parts use)`
lanes (at least one). Each lane runs its suites in order through the existing per-suite code.

## Why

Each suite queued and ran alone, so a check of five quick suites paid five waits for a runner
in a row (median check 14.8 min for 2.6 min of work).

## Not done

Suites with a build keep their order, so a shared build is made once. The cap does not yet
follow the per-task runner share (#3122).

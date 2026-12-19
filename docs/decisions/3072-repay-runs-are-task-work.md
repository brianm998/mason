# 3072: a repay task's run is task work, cannot be skipped, and waits out a testing pause

Decision: a repay task asks for runner units like any task's test step, `mason task skip` refuses it, and `repay::file_due` files nothing during a testing pause of scope `all`.

Status: accepted (task #3233). Amends 3141's repay rank.

## Problem

On 2026-12-18 three repay tasks owing the 4-shard `cargo-workspace` suite waited over two hours for runners while many were free: `hold_for_debt` still gave them the `gha-debt` share, so one other debt run holding a unit kept all of them waiting. `mason task skip --all` on them answered "already immune" and changed nothing.

## Decision

- `hold_for_debt` adds no `gha-debt` share for a run given a task's rank, labels the wait `repay #N: <suite> waiting for N runners`, and the repay payment no longer caps shards at `debt_units`. Maintenance debt runs and ledger re-runs keep both.
- `skip` refuses a repay task, naming cancel and `mason debt waive`; nothing is recorded.
- `file_due` skips every debt of a project that has a live testing pause of scope `all`.

## Not verified

No GitHub fake drives the repay path end to end: `repay_runners` runs local suites with the cap held, and the grant itself is proved by the scheduler test.

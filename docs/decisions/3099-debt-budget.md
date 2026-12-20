# 3099: a reserved, configurable share of capacity for debt work

Decision: while debt work waits for a shared resource, task work leaves it a share of that
resource's units. The share is larger at night and with more open debts, smaller (never below the
base share) while the queue is busy, and failed repay tasks are filed again after a backoff.

Status: proposed (task #3301). Needs the owner's approval: `crates/daemon/src/sched.rs`,
`crates/scheduler/**` and `docs/config/census*` are protected.

## Problem

On 2026-12-19 there were 1,050 open debts, the oldest 14.3 days old. A repay task ranks as task
work, so with the queue always full it waited behind new work, and a debt whose repay task failed
was never tried again.

## Decision

- `mason-scheduler`: `World::debt_share_pct`. While a debt payment or a repay run
  (`Rank::is_owed`) waits for a `Machine` resource or a runner pool of two units or more, other
  work may hold at most the units minus the reserved share (at least one unit, never all),
  less what debt work already holds. A flexible runner request is cut to what remains. The
  wait is `WaitCause::DebtShare`. With no debt work waiting nothing is held back, so an idle
  queue lets debt work use every unit; task work already running is never stopped.
  Needed because only the scheduler sees both queues at once.
- `repay.rs`: `share_at` gives the share: the base (`min_share_day`, or `min_share_night` between
  `night` times, local), grown linearly to twice the base from `scale_at` to `4 × scale_at`
  open debts, capped at `max_share`; while task work waits for more than is free it keeps
  `busy_floor` of the grown share and never less than the base. `file_due` keeps up to
  `max(max_repay_tasks, share × compile slots)` repay tasks open.
- Retry: a failed repay task is canceled by the daemon (marked `repay.retried`) and filed again
  once `retry_backoff_h` (6 h), doubled per earlier attempt up to eight times that (48 h), has
  passed since it failed. A repay task the owner canceled is never filed again.
- `mason debt list` and `mason status` print the share and why.

## Not done

The monitors' Landing/Debts view model (`DebtList`) carries no field for it, so the line is CLI
only. Adding a field would change both monitors' generated models.

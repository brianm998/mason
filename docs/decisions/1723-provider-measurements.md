# 1723: measure providers on `usage_runs`, per developing account

Task 1646. The owner wants providers compared as far as measurements show it.

## Decision

- Extend `usage_runs` (append-only migration) with `adapter` and `duration_ms` instead of a new table: it already holds account, model, tokens and cost for each attempt.
- Outcomes (landed, first try, rejections, red checks) come from `step_attempts` and the task state, joined in memory by `provider_stats::compute`; nothing is stored twice.
- A task is charged to the account that ran its last `develop`. Review and check outcomes belong to that account because the developer's work is what they judge.
- The figures are labelled measured, apart from the owner-given `tier` and `speed_tps`, which are never overwritten.

## Not decided

How a proxy or the Providers screen uses the figures; they only report.

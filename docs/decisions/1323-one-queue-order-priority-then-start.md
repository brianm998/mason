# 1323: every queue orders by priority, then by when the task first started

Decision: one ordering rule for every pipeline queue: person at a terminal, landing band, holding
band, tracker priority, the task's `started_at`, task id; debt payments last, oldest first.
Progress, request kind, per-request arrival, aging and `priority_first` are removed. Owner approved
2026-11-27 in the pipeline-health review.

- `started_at` is the time of the first admission. Send-backs, retries, takeovers and moves between
  states keep it; a canceled task that is revived gets a new one (owner's choice).
- A task's checks and test steps share its place, so a younger task's check never passes an older
  task's test step.
- The landing band stays ahead of priority (owner's choice).
- Aging is removed with the progress key. The bound on an exclusive request's freeze
  (`exclusive_max_wait_s`) stays: it limits how long a request holds the machine, not its place.
- Outside pipelines have no task start; their requests use their own arrival time.
- `[order] priority_first` and `max_wait_s` are read and ignored so existing files load.
- Trust: crates/scheduler/** is protected (budgets: the scheduler); the owner approved the change.
  Exit scripts s236, s262, s349, s385 and s1070 tested the removed behaviour and were changed to
  test the new rule, not deleted.

Not decided here: the unblock credit.

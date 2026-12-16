# 1345: a blocker ranks as if it started 30 minutes earlier

Decision: among tasks of the same priority, a task that queued tasks wait on (directly or through other waiting tasks) ranks by its effective start minus `[order] unblock_credit_s` (default 1800; 0 turns it off). The credit is flat, not per dependent (owner's choice), and a task whose dependents are canceled, failed or done loses it. It never outranks a different priority or a task that started more than the credit earlier.

- Owner approved 2026-11-27 (pipeline-health review). crates/scheduler is not changed; the credit is applied to the start handed to `Rank::new`.
- Not verified: behaviour on the live queue.
- Superseded for admission by 2759 (priority, then dependent count, then age); the credit still orders running tasks' requests.

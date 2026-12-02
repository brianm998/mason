# 1556: landing card data, planned groups, debt waiver

Decision: the daemon sends per-project landing cards with the planned batch groups; batch detail and history are RPCs; debts carry state and can be waived by the owner with a reason.

Why: the monitors draw one card per project and need the queue's future batches, finished batches, and a way to clear a debt that will never be paid.

- Planned groups call `plan::form_batch` repeatedly (`plan_groups`), so the preview and the real batching share one rule.
- A waived debt gets status `waived` rather than a deleted row, so history and audit stay. It needs the owner's identity and a reason; this is a gate change (a skipped suite is no longer owed) and waits for the owner's approval, as do the protected files touched: `crates/landing/src/plan.rs`, `crates/daemon/src/landing.rs`, `crates/daemon/src/suites.rs` and `scripts/exit/s1566.sh`.
- Split runs are stored per batch (`batch_splits`) because nothing structured recorded them; the tree is derived from which subset holds which.

# 2839: reconcile the runner holds from GitHub's job list

Decision (task #3065): GitHub's job list is the source of truth for MASON's own runs. Each minute
holds are shrunk to the live jobs of their run and runs nothing names are counted, then cancelled
after a grace, instead of showing a drift nobody acts on.

Why: on 2026-12-16 `mason status` said GitHub confirmed 6 of 19 units while all 19 ran, and
finished jobs of leased split runs kept their units while waiters queued.

Choices: never grow a hold from the job count; cancel only after a full record walk and the
30-minute orphan floor, only on MASON's own refs; ghost runs are ignored; the unowned count goes
through the existing other-workflows holder, so the pool limits are untouched.

Needs the owner: `crates/daemon/src/sched.rs` (protected, budgets) gains `shrink_remote_to` and
`adopted_remote_held`: they only give units back and list holds, and add no limit.

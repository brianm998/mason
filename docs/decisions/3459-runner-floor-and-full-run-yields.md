# 3459: a runner grant has a floor, and a queued full run gives way

**Context.** On 2026-12-22 21 of 20 GitHub units were in use and task requests had waited up to 11 h.
A sharded run was granted 1 of 8 units although it needs 4 to finish inside its limit, gave the
unit back and waited again. A full-CI run's jobs queued on GitHub ahead of the waiting tasks.

**Decision.** A flexible request for a sharded suite's runners has a floor of `min_shards`
(half the shards): it is not granted fewer, and while it waits it sets that many aside, which
lapses like a fixed request's reservation (`pool_reserve_max`). Where the run can come back to
this machine (`favor-remote`), one unit is still taken, as before.

The owner's choice: once a task request has waited 60 min, a full-CI run no runner has taken is
cancelled, and no unforced one is started, past `max_defer` too. A running run goes on. A rerun and
a run asked by hand or by a testing pause are left alone: their cancel would lose something.

The introspect tick no longer marks a `ci` schedule as run before it decides, so a deferred or
cancelled start stays due.

**Rejected.** Cancelling running full runs (the owner: progress is lost).

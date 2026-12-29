# 4319: the `test-suite` slot kept for landing is released when idle

#4621. One `test-suite` slot is kept for a landing batch that has not landed (added 2026-12-27 so a
batch does not wait behind task runs). It stayed kept while no batch existed.

**Decision**: once no unlanded batch has waited or held anything for `[order] landing_keep_idle_s`
(default 600, as `pool_reserve_max_s`), other work may take the slot. The time counts from the last
such activity, or from the daemon's first scheduling pass, so a run of batches keeps the slot.

**Trade-off**: a batch that arrives after the bound waits for a slot to free, as long as the run that
took it lasts. Set `landing_keep_idle_s = 0` to keep the slot always.

Not changed: the `gha` units kept for landing, and node placement.

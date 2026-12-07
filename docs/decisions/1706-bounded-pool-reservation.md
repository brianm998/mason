# 1706: a runner request reserves its units for a bounded time

**Status**: accepted, pending the owner's approval of the protected files.

**Context**: the planner sets aside the units of a waiter that does not fit, with no bound. A
check asking for 8 `gha` units with 4 free blocked nine smaller requests for up to two hours.

**Decision**: a non-flexible runner-pool waiter reserves for `[order] pool_reserve_max_s`
(default 600 s). After that smaller requests that fit may pass it; it keeps its rank and is
granted when enough is free. A check a node gave back asks flexibly and also watches for a node
with room, so it does not wait for all its units at all.

**Consequences**: a large request can be passed repeatedly and wait longer than before when small
requests keep arriving; the flexible path makes that rare for checks. Machine and `compile`
reservations are unchanged. Set `pool_reserve_max_s = 0` to restore the old behaviour.

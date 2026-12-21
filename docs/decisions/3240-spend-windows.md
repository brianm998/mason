# 3240 — Use recorded spend as a routing window

An adapter can report costs without reporting a rate limit. For prepaid
credits and monthly API budgets, MASON already knows the amount and reset
date. Append a window to the cached adapter readings using reported costs
since that reset. A successful read with no costs means zero use. If the
store read fails, omit the spend window until the next refresh.

Use zero at cycle start and cumulative spend now as the two readings for
the existing run-out projection. This includes idle time and avoids
extrapolating from a single burst. Keep fractions above one so exhausted
accounts remain visibly over budget. The proxy's existing pace comparison,
preferred-always selection and fiscal restraint need no new policy.

The window can lag costs by the cache interval and cannot account for
unreported charges. Live billing reconciliation was not verified.

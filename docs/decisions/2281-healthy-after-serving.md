# 2281: healthy is a milestone check, and a rollback keeps `previous`

Status: accepted (task #2382).

## Decision

- A start is healthy only after store open, recovery, the first admit pass and a loopback `/status` answer, then the `healthy_after` delay; a daemon that dies first is never marked healthy.
- Two crash rules: 3 unhealthy starts in 5 minutes, or 5 unclean exits in an hour (a `healthy` line does not clear the long one). The rollback alert and `update status` say which fired.
- `Runtimes::roll_back_to` sets `current` and leaves `previous`, so the loader cannot alternate between two bad builds; bad builds are never rollback targets.

## Alternatives

Keep the timer and only lengthen it: rejected, it stays a guess. Count crashes across healthy marks in the short rule: rejected, it would roll back a build that crashed once a day.

# 2085: A full GitHub pool draining behind an urgent task is a note

Status: accepted (task #2283)

overloaded:slots keeps its key but drops to `Severity::Note` when the only slow waits are for a
GitHub runner pool unit, an urgent task holds a pool run, and the pool still moves. "Still moves"
is judged per waiter from its holder facts: the wait is no longer than the holders' longest
current run, and the newest grant is younger than `wait_ms`. A note starts no health session.

The drain time is the holders' longest current run, not a typical drain measured over history:
the holder facts are already gathered and no history of pool drains exists. A wait longer than
that, a pool with no grant within `wait_ms`, no urgent holder, or any slow wait that is not a pool
wait (CPU gate, compile, node) keeps today's warning. The evidence names each urgent holder and
its age either way, so the owner sees why other tasks were passed over.

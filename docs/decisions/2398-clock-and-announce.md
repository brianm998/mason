# 2398: a stamp clock that cannot leap, and announcements re-derived at start

Decision: events are stamped `wall_at_start + monotonic elapsed`, never raised to `World::now` and
never clamped. Anchoring on `World::now` would keep one bad stamp alive across restarts.
The world clock stays pinned until the wall clock passes it; an owner alert says so.

Bounds: behind-bound 10 minutes (alert while `World::now` is more than that ahead of the wall
clock, derived on demand, so it clears on its own); ahead-bound 7 days (alert at start when the
wall clock is further ahead of the last event than any expected downtime).

Announcements: the start pass reads the store's release events of the last 24 h (a build record has
no event time) and re-checks the build's current outcome or visibility. The key is written only
after a successful POST, so the pass cannot double-post. A transient failure after the three tries
is retried by the sweeper after 1 minute, doubling, five retries, then given up
(`announce-gave-up.json`, owner alert for a week). Pending retries are in memory; a restart
re-derives them through the start pass.

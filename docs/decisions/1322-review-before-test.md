# 1322: review may run before test

Decision: testing and review share a rank in the definition validator and the engine, so either may come first. The reviewed templates run review first.

- A review red costs one more review instead of a queued test re-run (1,262 slot-hours waited in 14 days to 2026-11-27).
- Only the ordering rule between these two categories is relaxed; `on_red`, `max_rounds`, acyclic `next` and landing rules are unchanged.
- A warning marks the test-then-review order, which still works.

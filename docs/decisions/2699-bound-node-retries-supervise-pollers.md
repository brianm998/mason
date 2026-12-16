# 2699: bound node retries; supervise the node poller and hold reapers

Decision: an error must never stop the pipeline or wait silently. `execute` gives up on the nodes after 8 environmental failures in a row or 2 hours and returns an infrastructure "no result" (the caller retries or falls back, not charged to the change). Poller passes run under `catch_unwind`; reapers release `BUSY` by `Drop`; a 404 run is over; a node not polled for 3 intervals is Lost.

Why: a panic ended polling and reaping until restart, and unknown looks counted as active, so units leaked.

Not a gate, budget or verdict change: no trust files touched.

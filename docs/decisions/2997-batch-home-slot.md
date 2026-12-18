# 2997: a landing batch's checks stay on the slot that built it

Placement of landing checks ignored warmth (`warm_place` returns at once under `coordinator_only`), so each round, fold re-check and post-land check of a batch could land on a cold slot and rebuild the workspace (#1825's re-check: 6,605 objects pruned, 10+ min).

Decision: a batch has a home, the node and slot of its first build, kept in the data directory. Later checks go there, waiting up to the step home's `[nodes] home_wait` when the node is full, and say in the step text when they leave and why. The node is asked for the slot with a per-batch slot key, which its slot map already honours. This holds under `coordinator_only`.

Why `[nodes] home_wait` and not `landing.home_wait`: the landing config is read in protected `landing.rs`; the one wait already exists and means the same thing. A separate key can be added by the owner later.

Not decided: waiting for one busy slot on a node that has room elsewhere.

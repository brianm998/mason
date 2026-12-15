# 2564: wait a grace for a node slot after our own job ended

Decision: the coordinator keeps retrying a "no room" answer for `SLOT_RELEASE_GRACE` (30 s)
after one of this run's jobs ended on the node, because the node frees the slot only after
cleaning up leftovers.

Rejected: freeing the slot before cleanup (`node_run.rs` spawn), which lets another job run in a
slot whose leftovers are still running. Rejected: retrying every no-room answer, which would
stall a run behind other coordinators' jobs for up to 30 min at production poll rates.

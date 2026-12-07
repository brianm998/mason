# 1704: a run waiting for a GitHub runner moves to a node when one has room

Decision: a test step whose request for runner units has not been granted is re-opened for a
node's unit when a node that covers it has a free unit. The move happens after each node status
poll, in rank order, and keeps the request's id, rank and arrival (it is changed in place in the
broker's ledger, not withdrawn and queued again). A run granted, dispatched or running on GitHub
is never cancelled for a node. `[nodes] prefer = "github"` turns it off. A macOS `runs_on` suite
moves only to a node with Xcode; a node that refused the suite in the last 30 min, or that does
not cover it, is not chosen. A move is not a failure or a retry.

The other direction stays as it is: a nodes-preferring run waiting for a node unit when the node
is lost (not merely full) re-places through `nodewait`.

Why: placement was decided once. Five steps waited behind another project's CI with a node
partly idle.

Trust, why each protected file changed (owner approval needed): `crates/scheduler/src/ledger.rs`
(`Ledger::retarget`) and `crates/daemon/src/sched.rs` (`acquire_hopping`, `retarget_to_node`)
are needed because only the broker can change what a waiting lease asks for while keeping its
rank, and test steps waited behind another project's CI while a node had free slots. No change
to `suites.rs`: the run's placement follows the move through `place_of`.

Not decided here: landing batches and debt payments (one lease for several suites, or a capped
pool) are not moved.

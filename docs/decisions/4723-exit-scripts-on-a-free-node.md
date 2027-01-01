# 4723: a batch's exit scripts go to a free node

## Decision

When a landing batch's round has both `cargo-workspace` and an exit suite, and a node has a unit free as the round starts, the exit suite goes there and runs beside the cargo tests. With no free node the order stays as it was. It never waits for a node and never goes to GitHub for this.

## Trade-off

The exit runner on the node cannot read the cargo run's passed names, so it runs every selected script itself (decision 2751's answers are lost for that run). The runner minutes this costs are on an idle node; the batch ends sooner.

## Rules

- The run is pinned to nodes. No result from it means one more run on this Mac, in the suite's old place, and that run is the only verdict.
- A red cargo suite does not stop it: the result is of the same tree and is used.
- A unit is left on a node for another suite of the round that is already bound for it.

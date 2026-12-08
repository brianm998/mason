# 1872: node-host owner steps must be runnable

A step on a registered node must give `dir` and `expect`; the contract refuses it otherwise (a rebuilt card for `ask`, an error for `revise_steps`). When a node step's `run` names the task's branch, the daemon pushes that branch to the project remote when the card is posted, and refuses the card if it cannot ("branch not on the remote; push it or give the steps another way"). A successful push is silent in the card; this record is where it is said. `contract.rs` is protected; the change only adds refusals.

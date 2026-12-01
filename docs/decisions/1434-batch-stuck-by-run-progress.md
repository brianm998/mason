# 1434: a batch running suites is stuck when its run stops reporting

Decision: in `verifying` and `red` the batch header judges "stuck" from the last report of the batch's runs (progress record change, output, or an answered GitHub or node poll), with a limit of 10 minutes or the record's usual quiet time. It sends no usual phase time there. This is display only; no verdict reads it.

Why
- A stay in `verifying` takes 1 to 110 minutes depending on whether the run is narrowed, cached or whole, so a median over all of them flagged every whole-suite run.
- Recording the kind of each stay would need a store migration and changes in `landing.rs` (protected), and a first batch of each kind would still have no history. Leaving the time out can never show a wrong one.
- The data is read from what runs already leave, so `landing.rs` and `suites.rs` are unchanged.

Consequences
- A run that is alive but makes no progress (a node job that hangs while the node answers) is not flagged by the header; the run's own limits and stall watcher still end it.
- A wait for a slot or node is never "stuck" here, however long; the waits views show it.

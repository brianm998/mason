# 1520: health restart_round restarts from the step the task is stuck in

A task in `test` has an accepted develop round, so the health session restarts its test step (the default there) rather than develop. `from = develop` keeps the old behaviour. `contract.rs` (protected) gains the optional `from` property in the `acted` schema only; it needs the owner's approval.

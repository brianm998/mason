# 1751: Skip testing follows the pending-command rule

Status: accepted (task 1971).

Skip testing controls use the same pending label and busy state as every other row action (task 522). Skip testing for all no longer reports success when it queues commands; it reports it when every command has been answered, and names the refused ones. masond is unchanged: `skip_test` stays in `allowed_actions` for the whole testing state, so the client's `viewsToWait` ends the pending state.

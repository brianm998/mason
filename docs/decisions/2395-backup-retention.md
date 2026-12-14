# 2395: Keep the last N backups, prune after a healthy takeover

Status: accepted (update.rs is protected: owner approval needed).

Backups were never deleted. Now `[backups] keep` (default 5, 0 refused) bounds them. Pruning runs
in the successor right after its `healthy` mark, so a takeover that did not hold prunes nothing.
Restore points of the current and previous runtime, `stranded-*` files and the newest backup are
never selected. `--check` takes no backup at all (it copies straight to the self-test copy):
nothing restores it, so keeping and then pruning it would only write the store twice.
`quick_check` runs before every backup so a damaged page is never copied over a good kept set;
`backup_to` has its own read-only connection so the daemon's reads do not wait for the copy.
Rejected: pruning at takeover time (the new build may not hold).

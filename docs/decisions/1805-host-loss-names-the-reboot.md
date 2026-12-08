# 1805: A host lost in a Mac reboot is attributed to the reboot

Status: accepted (stage 1815).

An unclean reboot left lost hosts reported as "something killed them" and the downtime alert listed none.

## Decision

- The boot times in `downtime.log` are an attribution source after the kill ledger and daemon stops.
- Matching a loss to a downtime uses the restart text in its report, since the loss row has no heartbeat column (no store migration).
- #267 is unchanged: hosts survive a daemon restart; only a reboot is named.

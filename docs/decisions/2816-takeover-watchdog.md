Decision: a takeover waits while `syspolicyd` is held or pegged, and a watchdog using only Apple
binaries kills a successor that has not logged `reached-serving` within `serve_deadline_s` (600 s).

Why: a successor hung at `_dyld_start` or in `Daemon::start` stays alive with no HTTP server;
launchd does not restart it and rollback counted only crashes. The kill makes it one.

Trade-off: a legitimately slow recovery over 10 minutes is killed; raise `serve_deadline_s`.

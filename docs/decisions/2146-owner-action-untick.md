# 2146: owner-action ticks can be undone; the last tick closes after a grace

A new event `OwnerActionUnticked` takes a tick back; the reducer refuses an unknown item and one that is not ticked. The daemon allows it only while the task is open and only for an item the owner ticked: an item done because the token found it has no tick to take back.

Ticking the last open item no longer closes the task at once. The task stays open for `[owner_action] close_grace_s` (resources.toml, default 60) since the last tick; `closes_at_ms` in the task view says when. A re-check closes it once the grace has passed with every item still done, and the daemon's one-second loop runs that re-check at the grace's end, because the periodic one can be 15 minutes away. A task completed only by presence closes at once, as before.

The time of the last tick is kept in the daemon's memory, not in the log, so a restart inside the grace restarts the grace when the re-check first looks. That costs at most one extra grace and needs no new field on the tick event. The grace reads `Daemon::clock_ms`, which tests fix with `set_clock_ms`, so no test sleeps.

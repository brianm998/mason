# 3454: the daemon's start follows the release builds a restart cut off

Task 3733.

## Decision

- Only the builds that have no outcome at daemon start are followed. A build begun later is
  held by the thread that began it.
- The build's ordinary lock decides who follows it. A held lock leaves the build alone, so
  trains that bump the same branch take turns, as two new builds of them would. Trains with
  locks of their own are followed at once.
- The path records no new build. A record that stopped before `build` goes on as
  `Runner::resume` defines.
- A build that cannot be taken is retried until it has ended, with no limit: giving up would
  leave the schedule blocked until the next restart, which is the fault being fixed.

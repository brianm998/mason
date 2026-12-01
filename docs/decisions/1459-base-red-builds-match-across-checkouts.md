# 1459: a base-red build matches across checkouts

Status: accepted.

## Context
A build suite's failures are compiler locations with the absolute path of the checkout that built them. The last-round base check compared them as strings and read the base run without the suite's parser, so a build already red at the base was "could not check at the base" and failed the task. Known-red entries with no fix task raised an alert and nothing filed the task (#280).

## Decision
- Failing names are made relative to the repository, and deduplicated, before the last-round check records, compares or prints them. The suite's parser reads the base run.
- A location red at the base belongs to the suite's `build` ledger entry when there is one: same fix task, no new entry.
- A location the base run did not print is not called green unless the base build passed.
- The fix task of a red is not excused for it.
- A stale ledger entry with no fix task, or one gone or canceled, gets one filed by the periodic alert pass, through the same path as other base reds.

## Consequences
- Locations are matched by path and line; a different error on the same line counts as the same red, as equal names did before.
- Canceling a stale entry's fix task files another at the next pass. To stop that, quarantine the test as owner (such entries are left alone) or get it green.
- The comparison inside the suite run (`suites.rs`) is unchanged: changing it is verdict logic and needs the owner.

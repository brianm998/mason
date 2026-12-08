# 1792: An update that failed for an unreachable host is retried within minutes

Status: accepted (stage 1802, task #2012; touches protected `update.rs`, owner approval needed).

On 2026-12-07 the auto-update failed in five seconds because the marmot relay was down, and was not tried again for an hour.

## What changed

- A build exiting 75, or a failed source fetch, is an environmental failure. It is retried while the target is still the newest, after 2, 5, 10, 20 minutes, then hourly.
- Other failures (build, self-test, migration, golden replay) keep the hour's wait. A newer target replaces either at once.
- The retry time shows in the update status lines and banner.

## Not changed

What an update must prove before taking over.

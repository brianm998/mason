# 1759: release download snapshots are rows in a table, not events

Status: accepted (task 1974).

## Decision

Cumulative per-asset download counts are polled hourly and stored in `release_downloads`, a plain
table beside the event log, with a row only when an asset is new or its count changed.

## Why

- GitHub gives no history, so MASON's own snapshots are the only source for per-day figures.
- Snapshots are high-volume readings, not task events (decision 0004), so they stay out of the log.
- Writing only changes keeps quiet assets free. A deleted asset leaves no new row and its history
  stays.
- One repo shared by several projects is read once and recorded under each project.

## Consequences

- History starts at the first snapshot; nothing earlier is estimated.
- One request per repo per hour at Background priority, conditional on the ETag of page one.
- Unverified: whether the releases list's ETag changes when only a download count moves. If it
  does not, a follow-up should drop the conditional request or force a full read now and then.

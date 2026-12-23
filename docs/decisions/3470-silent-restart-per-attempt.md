# 3470: A silent test step is restarted once per attempt, at most four times a day

Task #3740.

## Context

`never_polled::silent_pass` said "once per attempt" but skipped a task with any sweep restart row
in `auto_retry_window` (24 h). The rows are per task, so a later silent attempt found the earlier
row and stood idle until a health session restarted it.

## Decision

- A silent step is skipped only if a sweep restart (silent, never polled or poll stale) was
  recorded after the open run started.
- At most `SILENT_CAP` (4) silent restarts per task in `auto_retry_window`. Never-polled and
  poll-stale restarts are not counted: they keep their own once-per-window rule.
- The `stuck:host` finding says how many silent restarts the task has had.
- Restart rows are stamped from the event clock (`Daemon::clock`), the clock a run's start is
  stamped from, so the two can be compared.
- Each silent restart logs the run id, its last note, and whether it had a step host directory
  and a suites directory.

## Consequences

More automatic restarts than before: up to 4 per task per window where there was 1. The restart
guard still refuses a step that is live or waiting.

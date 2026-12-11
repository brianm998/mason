# 2154: the known-red filer has a storm brake and needs output

Task #2358.

## Decision

1. More than `filer_storm_limit` (5) automatic filings from one filer (basecheck, exhausted) at one
   base within an hour become one urgent task listing them all, with one attention line.
2. No kept failing output, no task: it is logged and one attention line is raised.
3. A script killed at its per-script limit (`sNN (over N s)`) is filed as a normal-priority
   "sNN is slow" task and gets no ledger entry. It is still excused for the task that hit it.

## Why none of this hides a real red

A real failure with output under the limit still files its own urgent task at once. Only the
excess of a storm is merged, and the merged task is urgent and names every test, with each
ledger entry pointing at it, so tasks are excused exactly as before. Without output a task would
say nothing the agent could act on; the attention line makes it visible. A slow script is not a
failing test; it still shows as a task.

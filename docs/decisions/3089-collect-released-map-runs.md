# 3089: a released coverage-map run is collected before it is forgotten

Decision: a `covmap-` run record that the reaper released after GitHub finished it, with no
collect and no recorded cancel, stays in `live_run_ids`, so the next map pass reads its shard
artifacts (partial map allowed). Cancels by the backstop and the reconcile record `cancelled_by`.

Status: accepted (task #3281). Builds on #2857, #3016, #3089, #3090, #3114.

## Problem

The map stayed stale for 10 days: a finished run with 7 of 10 artifacts was released and its ref
deleted without being read, and nothing counted it as a failure.

## Not verified

No test drives real GitHub; the reaper-then-reattach path is proved on records and fakes.

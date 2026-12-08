# 1801: The coverage map belongs to the self project

Status: accepted (stage 1811).

One map file and one state file describe MASON's own workspace, yet every project got a run.

## Decision

- Only the project with `[self]` gets a map run; others are skipped in `pass`.
- Failures recorded before this change are cleared once, on the first pass.
- Alerts name the project and carry the log tail of a failed run.

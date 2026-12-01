# 1470: a scratch repository that reaches the cargo-only hook carries a stand-in

Status: accepted.

## Context
The daemon runs `bash scripts/cargo-only.sh run` after the cargo suite's command when an exit-scripts suite runs beside it (decision 1326). A test's scratch repository without that file goes red.

## Decision
A test fixture that reaches the hook holds a stand-in `scripts/cargo-only.sh`. The daemon is not changed here to skip a missing script; that is raised separately.

## Consequences
- The test's assertions stand as they were.
- A project without the script that selects both suites would still go red.

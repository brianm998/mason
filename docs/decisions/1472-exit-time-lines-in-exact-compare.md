# 1472: exact comparisons of the exit runner's output drop its timing lines

Status: accepted.

## Context
Since #1277 the exit runner prints a `MASON-EXIT-TIME` line for each script it runs. s759 compared the whole output with `PASS s001` and failed.

## Decision
Filter the timing lines in the test, as 1357 did for the Rust budget test. The runner keeps printing them: the daemon's weights file is built from them.

## Consequences
- The comparison still rejects any other extra line.

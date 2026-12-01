# 1473: s759 removes the timing lines before comparing

Status: accepted (#1479).

## Context

Since #1277 `scripts/run-changed-exit-scripts.sh` prints `MASON-EXIT-TIME sNNN <seconds>` for each script it runs. s759 compared the runner's whole output with `PASS s001`, so it failed.

## Decision

s759 removes lines starting `MASON-EXIT-TIME ` from the output of that one case, then compares exactly. `scripts/exit/s1483.sh` fails if the removal goes away.

## Alternatives rejected

- Replace the exact check with a search for `PASS s001`: it would accept any extra output, which weakens the test.
- Print the timing line only when an environment variable asks: the daemon reads these lines to keep the shard weights, so this changes the runner's contract.

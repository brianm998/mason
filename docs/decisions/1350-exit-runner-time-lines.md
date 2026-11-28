# 1350: the MASON-EXIT-TIME line is part of the runner's output

Decision: `run-changed-exit-scripts.sh` prints `MASON-EXIT-TIME <id> <secs>` per script that ran (read by `record-exit-weights.sh`). Tests that pin the PASS/FAIL output compare the verdict lines with these filtered out and assert the timing line separately. The runner is not changed.

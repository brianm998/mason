# 1327: a check folds the base only when that changes the answer

Decision: develop `run_check` merges the base only on a shared changed file, an explicit `merge_base: true`, a fixed seen red, or more than 100 base commits since the last fold. The test step still always folds.

- Why: every fold makes a new tree, defeating tree-keyed reuse (166 checks on 11-26/27).
- Cost: a conflict surfaces at the test step or on the next check that shares a file, not at once.
- Owner approved 2026-11-27 (pipeline-health review). `contract.rs` is protected; the change there is the new argument only.

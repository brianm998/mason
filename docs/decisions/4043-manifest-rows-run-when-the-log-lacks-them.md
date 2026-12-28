# 4043: A manifest row the cargo log lacks runs, in the changed-scripts runner

Decision: the cargo run beside the changed exit scripts may be narrowed to the change, so a manifest row
it lacks says nothing. `run-changed-exit-scripts.sh` runs that row with `cargo test`. The row stays red
when the run fails, or a filter matches no passing test or matches a failed or ignored one. This amends
2896, which failed such a row without running it. The whole run (`run-exit-scripts.sh`) is unchanged.

Alternatives: adding every row's tests to `.mason/regression-tests.txt` (grows with each row and each
base red); passing an unrun row (a row could then pass with no test behind it).

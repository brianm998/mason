# 1899: s06's cargo tail moves to its own script

Decision: move the three-crate cargo test run out of s06.sh into s2124.sh, guard unchanged.
Rejected: raising the 900 s limit (decision 0757 rejects it); dropping the tests (weakens the
landing gate); letting landing reuse the batch cargo run (an owner decision, not made here).

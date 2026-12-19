# 2998: landing overlap by touched files and covered tests

Decision: batch overlap treats the shared `cargo-workspace` suite as an overlap only when the
coverage-map tests of the two changes intersect, falling back to the old suite rule when the map
does not know a file. Why: every Rust batch listed the suite, so `parallel` and `speculate` could
never run two at once. Cost: a stale map can call two batches disjoint that interact through an
untracked path; the unknown-file fallback and the batch's own test run bound that risk.

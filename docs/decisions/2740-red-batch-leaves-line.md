# 2740: a red batch leaves the line

Decision: once a batch is red and in its search (rerun, fix, blame, split), it no longer counts as
running for the formation check. Why: with `parallel = 1` every Rust batch overlaps, so one red
batch blocked the lane for hours. Alternative kept for L7: stacking on the running batch.

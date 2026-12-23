# 3538: s2239 overlaps the fold test with a listed few landing tests

Context: s2239 (see 2014) ran the whole `it landing` filter beside `fold_recheck_beats` three
times and passed the 900 s script limit.

Decision: run six named tests instead: a clean landing, a flaky rerun, two batches in a row, a
step sequence and two moved-base landings, one of which goes through the re-check. All land a
batch, so they set and clear the batch promote state the fold test reads.

Why: splitting the script would keep the same three full runs of the landing tests, which the
workspace suite already runs.

Consequence: the other landing tests no longer overlap the fold test here, so a collision that
only one of them could cause is not caught by this script. A listed test that fails now fails
s2239, where the old script ignored the landing run's result. Renaming a listed test means
updating the list.

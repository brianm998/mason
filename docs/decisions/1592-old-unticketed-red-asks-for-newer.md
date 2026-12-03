# 1592: an old unticketed red full test asks for a newer one

Decision: a red full test with unticketed jobs, older than `full_test_max_age` with commits since, answers `WholeUntilNewer` instead of `Whole`.

Why: `Whole` never asks the schedule for a new full test, so batches ran the whole suite for days. The batch still runs the whole suite until the newer test finishes, so none is less tested. A young test stays `Whole`.

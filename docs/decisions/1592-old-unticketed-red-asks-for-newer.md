# 1592: an old unticketed red full test asks for a newer one

Decision: a red full test with unticketed jobs, older than `full_test_max_age` with commits since, answers `WholeUntilNewer` instead of `Whole`.

Why: `Whole` never asks the schedule for a new full test, so batches ran the whole suite for days. The batch still runs the whole suite until the newer test finishes, so none is less tested. A young test stays `Whole`.

**Superseded (owner, 2026-12-08).** Narrowing no longer depends on the last full test: batches narrow by the changed files and measured coverage alone, whatever that test's verdict or age. `narrow_past_red`, `full_test_max_age` and `request_full_test` are still accepted in `landing.toml` and ignored. The nightly full test finds reds and files a ticket per failing group; it does not decide what may be skipped.

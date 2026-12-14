# 2523 — Store per-test landing evidence alongside the split history

The named failures that a suite sets aside as flaky or base-red can disappear before the landing ladder receives its red suite list. Capture the suite's parsed failures and classifications at that boundary. Record later reruns, impact or coverage suspects, and split answers as the ladder observes them. An explicit pass counts as a negative split result. A skipped test or a probe with no answer supplies no negative evidence.

Store one row keyed by batch, suite, and test in an append-only migration. Preserve the first observed run and error. References use the sequence number assigned when a split is written. Keep parsed report data with reusable verification results so replay can describe what a cached probe saw. Older cache entries supply only the evidence they contain.

A task parked after a split is attributed to the named failures reproduced by its group. A test with a different failure signature at the base has a separate base label and can still be attributed to a task. When a group goes back without enough per-test evidence, the affected test remains unresolved in the view.

The ladder still takes its verdicts, ordering, and blame decisions from its existing inputs. All writes and reads of the per-test report serve reporting only.

# 2980: defer indirect tests under load

Decision: with `[flow]` levels set, an overloaded pipeline makes the test step run the direct
tests only and owe the indirect picks as a deferred `tests:list` debt, instead of the owner
skipping the whole step. A task with such a debt is untested for batching. Reason: about 195 test
steps were skipped by hand in two days, each landing alone with a debt nothing paid.

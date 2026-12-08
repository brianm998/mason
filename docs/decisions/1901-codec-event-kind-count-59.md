# 1901: the codec test's kind count is 59

Decision 1875 guards the count with an exhaustive match. Two variants were added and the stale count was not updated, so the expected count moves from 57 to 59. This is not a new policy.

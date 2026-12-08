# 1875: the codec test's kind count is guarded by an exhaustive match

The expected count tracks the `EventKind` enum. An exhaustive match without a wildcard in the codec tests makes a new variant fail to compile until it is listed and sampled, so the count cannot drift silently.

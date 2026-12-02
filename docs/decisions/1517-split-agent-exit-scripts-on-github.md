# 1517: keep the exit-scripts split for a prefixed command

Decision: the `MASON_EXIT_ONLY` prefix does not make a check something other than the suite's own selection, so it keeps `shards` and its shard command carries the prefix. Every runner selects the same scripts and keeps its share by `MASON_EXIT_SHARD`.

Why not record `shards_wanted` on whole runs too: `wait_for_grant` returns without a re-split hook for them, so a short grant would refuse the check instead of holding it. Why not drop the `cmd == command` guard: a check narrowed to named tests must stay whole; it now says why in its progress line.
No limit or gate is changed.

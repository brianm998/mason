# 3819: a waiting shard polls its node itself

A split run that gets "no node is taking work" just after one of its shards ended polls that node
on each try, beside the poller, for the same 30 s as before (`SLOT_RELEASE_GRACE`).

- Only an answer replaces the coordinator's view. A request that fails changes nothing, so these
  extra polls never count towards `lost_after_polls`: losing a node stays the poller's decision.
- An answer that says the node is not accepting is believed, and the run goes to its next place
  when the 30 s are over.
- Cost: one status request per `2 * poll_interval()` (2 s) and waiting shard, at most 30 s long.

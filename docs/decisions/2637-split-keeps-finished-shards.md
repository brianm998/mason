# 2637: a split check keeps the shards the node finished

Decision: when the node part of a split check fails as environmental after some shards finished
(and the caller can take shards back), the finished results are kept and only the failed, cut and
unstarted shards run on GitHub. Without a finished shard, or for a non-environmental error, the
failure is returned as before. A red finished shard still fails the merged check.

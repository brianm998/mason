# 1734: group `· shard N:` jobs by their name before the shard number

Decision: a job named `<name> · shard N` or `<name> · shard N: <list>` belongs to the group `<name> · shard *`. A ticket naming the group, or any per-shard key of it, covers every shard.

Why: failures of different shards of one matrix job are usually one cause; the old key gave each shard a ticket. Matching on the prefix keeps tickets filed before this change from being filed again. Different operating systems differ in the prefix and stay separate.

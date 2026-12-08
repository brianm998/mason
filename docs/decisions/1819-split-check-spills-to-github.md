# 1819: A split check sends the shards its node has no room for to GitHub, under one limit

Status: accepted (stage 2044).

A check split into shards ran on a node a few shards at a time, each with the whole time limit and nothing bounding the total. Marmot at `max_jobs = 6` runs three at once, so an 8-shard check with a 60-minute limit could run three rounds (run 10905 of task #1763: 02:43 to 07:31, then a timeout).

## Decision

- `node_split::plan` (pure): of `n` shards the node takes as many as its width allows now (`width`, unchanged); the others go to GitHub at once. A suite that may not run on GitHub (`github = false`, or a project with no `[remote_runs]`) keeps today's behaviour: every shard is the node's and they run in turn.
- The GitHub shards run with the existing `only` list and the same shard numbering and lists as the node's, in the check's place in the GitHub line (`fallback_lease_under` asks the broker for `n` runner units beside the check's node unit). The check still holds one broker unit of the node.
- One limit for the check (`node_split::Budget`): the suite's limit from the start of the first shard, plus the time shards waited for a runner or a slot. A shard that starts gets what is left as its own limit; one that would start after the end is not run and the answer says so (timed out). Shards still running are stopped by their own, shortened limit.
- A node shard that ends with no result (#2028, `is_no_result`) halts the node: no further shard starts there, and the shards not started go to GitHub.
- The answer (`ran_on`) lists, per shard, where it ran and for how long: `split 4 ways: shard 1 on node n1, 10 s; shard 2 on GitHub, 30 s; ...`. Merging keeps shard order and the worst status.
- A failure or stop of either part is the check's: an environmental failure of the GitHub part sends the whole check on to the next place, as a node with no room does.

## Not verified

Nothing here was run against a real node or GitHub. The unit tests cover the plan, the merge and the budget; the integration tests (`split_hosts`) use closures as the node and GitHub; `scripts/exit/s2044.sh` is the end-to-end rig and was written without being run here (its fake-GitHub artifacts, the tap parser's reading of four merged one-test outputs, and where the records name the shards are assumptions). A replay after a daemon restart makes the GitHub part again.
